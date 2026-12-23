use super::body::{Encoder, RuleForm, SchemaMigrationCanonicalError};
use super::dictionary::MigrationDictionaries;
use crate::admin::types::{
    AddSchemaRuleOp, AlterFunctionOp, BindValidatorOp, CheckFunctionOp, CreateIndexOp,
    CreateTableOp, FieldRuleDto, NumDto, RemoveSchemaRuleOp, RenameFunctionOp, RenameIndexOp,
    RenameTableOp, RenameValidatorOp, SetTableSchemaOp, UnbindValidatorOp,
};
use crate::read::filter::FilterValue;
use crate::read::IdPath;
#[cfg(test)]
use shamir_types::types::value::QueryValue;

const PREFIX: &[u8] = b"shamir-db schema migration op v1\0";

#[path = "legacy.rs"]
mod legacy;

/// Lazy resolution: a nonempty id-addressed path needs this operation's
/// pinned repository dictionary; a path-free operation encodes without
/// any pin. An unpinned repo refuses only at the first real path.
fn resolve_path<'a>(
    dictionaries: &'a MigrationDictionaries,
    repo: &str,
    path: &IdPath,
) -> Result<Vec<&'a str>, SchemaMigrationCanonicalError> {
    if path.segments().is_empty() {
        return Ok(Vec::new());
    }
    dictionaries.for_repo(repo)?.resolve_path(path)
}

fn start(tag: u16) -> Encoder {
    let mut encoder = Encoder::new();
    encoder.bytes.extend_from_slice(PREFIX);
    encoder.u16(tag);
    encoder
}

fn finish(encoder: Encoder) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    Ok(encoder.bytes)
}

pub(super) fn encode_create_table(
    value: &CreateTableOp,
    dictionaries: &MigrationDictionaries,
    form: RuleForm,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let mut encoder = start(1);
    encoder.str(&value.create_table)?;
    encoder.str(&value.repo)?;
    encoder.bool(value.if_not_exists);
    match &value.retention {
        None => encoder.u8(0),
        Some(retention) => {
            encoder.u8(1);
            encoder.optional_u64(retention.max_age_secs.as_ref())?;
            encoder.optional_u64(retention.max_count.as_ref())?;
            encoder.optional_u64(retention.min_count.as_ref())?;
        }
    }
    match &value.schema {
        None => encoder.u8(0),
        Some(rules) => {
            encoder.u8(1);
            encoder.count(rules.len())?;
            for rule in rules {
                encode_rule(&mut encoder, rule, dictionaries, &value.repo, form)?;
            }
        }
    }
    finish(encoder)
}

pub(super) fn encode_rename_table(
    value: &RenameTableOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let RenameTableOp {
        rename_table,
        to,
        repo,
    } = value;
    let mut encoder = start(3);
    encoder.str(rename_table)?;
    encoder.str(to)?;
    encoder.str(repo)?;
    finish(encoder)
}

pub(super) fn encode_create_index(
    value: &CreateIndexOp,
    dictionaries: &MigrationDictionaries,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    if value.functional_args.is_some() {
        return Err(SchemaMigrationCanonicalError::InvalidModel(
            "functional_args are not admitted in the canonical encoding".to_owned(),
        ));
    }
    let mut encoder = start(4);
    encoder.str(&value.create_index)?;
    encoder.str(&value.table)?;
    encode_paths(&mut encoder, &value.fields, dictionaries, &value.repo)?;
    encoder.bool(value.unique);
    encoder.bool(value.sorted);
    encoder.str(&value.repo)?;
    encode_optional_str(&mut encoder, value.index_type.as_ref())?;
    encode_optional_str(&mut encoder, value.fts_tokenizer.as_ref())?;
    encode_optional_str(&mut encoder, value.fts_language.as_ref())?;
    encode_optional_str(&mut encoder, value.functional_op.as_ref())?;
    encoder.u8(0);
    encoder.optional_u32(value.vector_dim.as_ref())?;
    encode_optional_str(&mut encoder, value.vector_metric.as_ref())?;
    encode_optional_str(&mut encoder, value.vector_quantization.as_ref())?;
    encode_paths(&mut encoder, &value.include, dictionaries, &value.repo)?;
    encoder.bool(value.if_not_exists);
    finish(encoder)
}

pub(super) fn encode_rename_index(
    value: &RenameIndexOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let RenameIndexOp {
        rename_index,
        to,
        table,
        repo,
        if_exists,
        request_id: _,
    } = value;
    let mut encoder = start(6);
    encoder.str(rename_index)?;
    encoder.str(to)?;
    encoder.str(table)?;
    encoder.str(repo)?;
    encoder.bool(*if_exists);
    finish(encoder)
}

pub(super) fn encode_set_schema(
    value: &SetTableSchemaOp,
    dictionaries: &MigrationDictionaries,
    form: RuleForm,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let mut encoder = start(7);
    encoder.str(&value.set_table_schema)?;
    encoder.str(&value.repo)?;
    encoder.count(value.schema.len())?;
    for rule in &value.schema {
        encode_rule(&mut encoder, rule, dictionaries, &value.repo, form)?;
    }
    encoder.optional_u64(value.expected_version.as_ref())?;
    finish(encoder)
}

pub(super) fn encode_add_schema_rule(
    value: &AddSchemaRuleOp,
    dictionaries: &MigrationDictionaries,
    form: RuleForm,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let mut encoder = start(8);
    encoder.str(&value.add_schema_rule)?;
    encoder.str(&value.repo)?;
    encode_rule(&mut encoder, &value.rule, dictionaries, &value.repo, form)?;
    finish(encoder)
}

pub(super) fn encode_remove_schema_rule(
    value: &RemoveSchemaRuleOp,
    dictionaries: &MigrationDictionaries,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let mut encoder = start(9);
    encoder.str(&value.remove_schema_rule)?;
    encoder.str(&value.repo)?;
    let path = resolve_path(dictionaries, &value.repo, &value.path)?;
    encoder.count(path.len())?;
    for segment in path {
        encoder.str(segment)?;
    }
    finish(encoder)
}

/// One canonical schema rule: paths resolve through the pinned dictionary
/// back to their semantic spellings, so the checksum is spelling-stable.
fn encode_rule(
    encoder: &mut Encoder,
    rule: &FieldRuleDto,
    dictionaries: &MigrationDictionaries,
    repo: &str,
    form: RuleForm,
) -> Result<(), SchemaMigrationCanonicalError> {
    if form == RuleForm::BeforeFieldIds {
        return legacy::encode_rule(encoder, rule, dictionaries, repo);
    }
    let path = resolve_path(dictionaries, repo, &rule.path)?;
    encoder.count(path.len())?;
    for segment in path {
        encoder.str(segment)?;
    }
    encoder.str(&rule.r#type)?;
    let constraints = &rule.constraints;
    encoder.optional_bool(constraints.required.as_ref())?;
    encoder.optional_bool(constraints.nullable.as_ref())?;
    encoder.optional_bool(constraints.unsigned.as_ref())?;
    encode_num_bound(encoder, constraints.min.as_ref())?;
    encode_num_bound(encoder, constraints.max.as_ref())?;
    encoder.optional_u64(constraints.len.as_ref())?;
    encoder.optional_u64(constraints.max_len.as_ref())?;
    encoder.optional_u64(constraints.min_len.as_ref())?;
    if constraints.one_of.is_some() {
        return Err(SchemaMigrationCanonicalError::InvalidModel(
            "one_of is not admitted in the canonical encoding".to_owned(),
        ));
    }
    encoder.u8(0);
    match &constraints.default {
        None => encoder.u8(0),
        Some(value) => {
            encoder.u8(1);
            encode_default_value(encoder, value, 0)?;
        }
    }
    encode_optional_str(encoder, constraints.array_of.as_ref())?;
    encode_optional_str(encoder, constraints.format.as_ref())?;
    if constraints.scalar.is_some() || constraints.compare.is_some() {
        return Err(SchemaMigrationCanonicalError::InvalidModel(
            "scalar and compare constraints are not admitted in the canonical encoding".to_owned(),
        ));
    }
    if constraints.foreign_key.is_some() || constraints.unique.is_some() {
        return Err(SchemaMigrationCanonicalError::InvalidModel(
            "foreign_key and unique constraints are not admitted in the canonical encoding"
                .to_owned(),
        ));
    }
    encoder.u8(0);
    encoder.u8(0);
    encoder.bool(constraints.auto_now);
    encoder.bool(constraints.auto_now_add);
    Ok(())
}

fn encode_num_bound(
    encoder: &mut Encoder,
    bound: Option<&NumDto>,
) -> Result<(), SchemaMigrationCanonicalError> {
    match bound {
        None => encoder.u8(0),
        Some(NumDto::Int(value)) => {
            encoder.u8(1);
            encoder.u8(0);
            encoder.i64(*value);
        }
        Some(NumDto::F64(value)) => {
            if !value.is_finite() {
                return Err(SchemaMigrationCanonicalError::InvalidModel(
                    "non-finite schema bound".to_owned(),
                ));
            }
            encoder.u8(1);
            encoder.u8(1);
            encoder
                .bytes
                .extend_from_slice(&value.to_bits().to_be_bytes());
        }
    }
    Ok(())
}

/// Literal-only canonical default: null/bool/int/float/string/binary/list.
/// Expression, reference and navigation defaults are refused.
fn encode_default_value(
    encoder: &mut Encoder,
    value: &FilterValue,
    depth: usize,
) -> Result<(), SchemaMigrationCanonicalError> {
    if depth > 64 {
        return Err(SchemaMigrationCanonicalError::InvalidModel(
            "schema default nesting exceeds 64".to_owned(),
        ));
    }
    match value {
        FilterValue::Null => encoder.u8(0),
        FilterValue::Bool(value) => {
            encoder.u8(1);
            encoder.bool(*value);
        }
        FilterValue::Int(value) => {
            encoder.u8(2);
            encoder.i64(*value);
        }
        FilterValue::Float(value) => {
            if !value.is_finite() {
                return Err(SchemaMigrationCanonicalError::InvalidModel(
                    "non-finite schema default".to_owned(),
                ));
            }
            encoder.u8(3);
            encoder
                .bytes
                .extend_from_slice(&value.to_bits().to_be_bytes());
        }
        FilterValue::String(value) => {
            encoder.u8(6);
            encoder.str(value)?;
        }
        FilterValue::Binary(value) => {
            encoder.u8(7);
            encoder.bytes(value)?;
        }
        FilterValue::Array(values) => {
            encoder.u8(8);
            encoder.count(values.len())?;
            for value in values {
                encode_default_value(encoder, value, depth + 1)?;
            }
        }
        _ => {
            return Err(SchemaMigrationCanonicalError::InvalidModel(
                "non-literal schema default is not admitted in the canonical encoding".to_owned(),
            ))
        }
    }
    Ok(())
}

fn encode_paths(
    encoder: &mut Encoder,
    paths: &[IdPath],
    dictionaries: &MigrationDictionaries,
    repo: &str,
) -> Result<(), SchemaMigrationCanonicalError> {
    encoder.count(paths.len())?;
    for path in paths {
        let segments = resolve_path(dictionaries, repo, path)?;
        encoder.count(segments.len())?;
        for segment in segments {
            encoder.str(segment)?;
        }
    }
    Ok(())
}

pub(super) fn encode_rename_function(
    value: &RenameFunctionOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let RenameFunctionOp {
        rename_function,
        to,
    } = value;
    let mut encoder = start(12);
    encoder.str(rename_function)?;
    encoder.str(to)?;
    finish(encoder)
}

pub(super) fn encode_check_function(
    value: &CheckFunctionOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let CheckFunctionOp { check_function } = value;
    let crate::admin::types::function_ops::CheckFunctionSpec {
        lang,
        wasm,
        source,
        optimize,
    } = check_function;
    let resolved_lang = lang
        .as_deref()
        .unwrap_or(if wasm.is_some() { "wasm" } else { "rust" });
    let resolved_optimize = optimize.as_deref().unwrap_or("auto");
    let mut encoder = start(13);
    encoder.str(resolved_lang)?;
    encode_optional_str(&mut encoder, wasm.as_ref())?;
    encode_optional_str(&mut encoder, source.as_ref())?;
    encoder.str(resolved_optimize)?;
    finish(encoder)
}

pub(super) fn encode_alter_function(
    value: &AlterFunctionOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let AlterFunctionOp {
        alter_function,
        optimize,
    } = value;
    let mut encoder = start(14);
    encoder.str(alter_function)?;
    encoder.str(optimize)?;
    finish(encoder)
}

pub(super) fn encode_rename_validator(
    value: &RenameValidatorOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let RenameValidatorOp {
        rename_validator,
        to,
    } = value;
    let mut encoder = start(17);
    encoder.str(rename_validator)?;
    encoder.str(to)?;
    finish(encoder)
}

pub(super) fn encode_bind_validator(
    value: &BindValidatorOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let BindValidatorOp {
        bind_validator,
        db,
        repo,
        table,
        ops,
        priority,
    } = value;
    let mut encoder = start(18);
    encoder.str(bind_validator)?;
    encoder.str(db)?;
    encoder.str(repo)?;
    encoder.str(table)?;
    encoder.count(ops.len())?;
    for op in ops {
        encoder.u8(match op {
            crate::WriteOp::Insert => 0,
            crate::WriteOp::Update => 1,
            crate::WriteOp::Upsert => 2,
            crate::WriteOp::Delete => 3,
        });
    }
    encoder.u16(*priority);
    finish(encoder)
}

pub(super) fn encode_unbind_validator(
    value: &UnbindValidatorOp,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let UnbindValidatorOp {
        unbind_validator,
        db,
        repo,
        table,
    } = value;
    let mut encoder = start(19);
    encoder.str(unbind_validator)?;
    encoder.str(db)?;
    encoder.str(repo)?;
    encoder.str(table)?;
    finish(encoder)
}

#[cfg(test)]
pub(crate) fn canonical_query_value(
    value: &shamir_types::types::value::QueryValue,
) -> Result<Vec<u8>, SchemaMigrationCanonicalError> {
    let mut encoder = Encoder::new();
    encode_value(&mut encoder, value, 0)?;
    Ok(encoder.bytes)
}

fn encode_optional_str(
    encoder: &mut Encoder,
    value: Option<&String>,
) -> Result<(), SchemaMigrationCanonicalError> {
    encoder.optional(value, |e, value| e.str(value))
}

#[cfg(test)]
pub(super) fn encode_value(
    encoder: &mut Encoder,
    value: &QueryValue,
    depth: usize,
) -> Result<(), SchemaMigrationCanonicalError> {
    if depth > 64 {
        return Err(SchemaMigrationCanonicalError::InvalidModel(
            "query value nesting exceeds 64".to_owned(),
        ));
    }
    match value {
        QueryValue::Null => encoder.u8(0),
        QueryValue::Bool(value) => {
            encoder.u8(1);
            encoder.bool(*value);
        }
        QueryValue::Int(value) => {
            encoder.u8(2);
            encoder.i64(*value);
        }
        QueryValue::F64(value) => {
            if !value.is_finite() {
                return Err(SchemaMigrationCanonicalError::InvalidModel(
                    "non-finite query float".to_owned(),
                ));
            }
            encoder.u8(3);
            encoder
                .bytes
                .extend_from_slice(&value.to_bits().to_be_bytes());
        }
        QueryValue::Big(value) => {
            encoder.u8(4);
            encoder.str(&value.to_string())?;
        }
        QueryValue::Dec(value) => {
            encoder.u8(5);
            encoder.str(&value.to_string())?;
        }
        QueryValue::Str(value) => {
            encoder.u8(6);
            encoder.str(value)?;
        }
        QueryValue::Bin(value) => {
            encoder.u8(7);
            encoder.bytes(value)?;
        }
        QueryValue::List(values) => {
            encoder.u8(8);
            encoder.count(values.len())?;
            for value in values {
                encode_value(encoder, value, depth + 1)?;
            }
        }
        QueryValue::Set(values) => {
            encoder.u8(9);
            let mut items = Vec::with_capacity(values.len());
            for value in values {
                let mut item = Encoder::new();
                encode_value(&mut item, value, depth + 1)?;
                items.push(item.bytes);
            }
            items.sort();
            if items.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(SchemaMigrationCanonicalError::InvalidModel(
                    "duplicate canonical set values".to_owned(),
                ));
            }
            encoder.count(items.len())?;
            for item in items {
                encoder.bytes(&item)?;
            }
        }
        QueryValue::Map(values) => {
            encoder.u8(10);
            let mut entries = Vec::with_capacity(values.len());
            for (key, value) in values {
                let mut encoded_value = Encoder::new();
                encode_value(&mut encoded_value, value, depth + 1)?;
                entries.push((key.as_bytes(), encoded_value.bytes));
            }
            entries.sort_by(|left, right| left.0.cmp(right.0));
            encoder.count(entries.len())?;
            for (key, value) in entries {
                let key = std::str::from_utf8(key).map_err(|_| {
                    SchemaMigrationCanonicalError::InvalidModel("map key is not UTF-8".to_owned())
                })?;
                encoder.str(key)?;
                encoder.bytes(&value)?;
            }
        }
    }
    Ok(())
}
