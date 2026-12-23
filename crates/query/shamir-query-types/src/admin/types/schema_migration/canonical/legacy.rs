//! The rule encoding of canonical version 1 before field ids: the `default`
//! tags were binary `4`, string `5`, array `6`, and `one_of`, `foreign_key`
//! and `unique` were encoded. It only recognises a migration the journal
//! recorded then; nothing new is admitted under it.

use super::super::body::{Encoder, SchemaMigrationCanonicalError};
use super::super::dictionary::MigrationDictionaries;
use super::{encode_num_bound, encode_optional_str, resolve_path};
use crate::admin::types::{FieldRuleDto, FkAction};
use crate::ops::write::DVal;
use crate::read::filter::FilterValue;

const MAX_DEPTH: usize = 64;

fn invalid(reason: &str) -> SchemaMigrationCanonicalError {
    SchemaMigrationCanonicalError::InvalidModel(reason.to_owned())
}

pub(super) fn encode_rule(
    encoder: &mut Encoder,
    rule: &FieldRuleDto,
    dictionaries: &MigrationDictionaries,
    repo: &str,
) -> Result<(), SchemaMigrationCanonicalError> {
    let constraints = &rule.constraints;
    if constraints.scalar.is_some() || constraints.compare.is_some() {
        return Err(invalid(
            "scalar and compare constraints were never admitted",
        ));
    }
    let path = resolve_path(dictionaries, repo, &rule.path)?;
    encoder.count(path.len())?;
    for segment in path {
        encoder.str(segment)?;
    }
    encoder.str(&rule.r#type)?;
    encoder.optional_bool(constraints.required.as_ref())?;
    encoder.optional_bool(constraints.nullable.as_ref())?;
    encoder.optional_bool(constraints.unsigned.as_ref())?;
    encode_num_bound(encoder, constraints.min.as_ref())?;
    encode_num_bound(encoder, constraints.max.as_ref())?;
    encoder.optional_u64(constraints.len.as_ref())?;
    encoder.optional_u64(constraints.max_len.as_ref())?;
    encoder.optional_u64(constraints.min_len.as_ref())?;
    match &constraints.one_of {
        None => encoder.u8(0),
        Some(values) => {
            encoder.u8(1);
            encoder.count(values.len())?;
            for value in values {
                encode_member(encoder, value, dictionaries, repo, 0)?;
            }
        }
    }
    match &constraints.default {
        None => encoder.u8(0),
        Some(value) => {
            encoder.u8(1);
            encode_default(encoder, value, 0)?;
        }
    }
    encode_optional_str(encoder, constraints.array_of.as_ref())?;
    encode_optional_str(encoder, constraints.format.as_ref())?;
    match &constraints.foreign_key {
        None => encoder.u8(0),
        Some(key) => {
            let field = resolve_path(dictionaries, repo, &key.ref_field)?;
            let &[field] = field.as_slice() else {
                return Err(invalid("a foreign key referenced one field"));
            };
            encoder.u8(1);
            encoder.str(&key.ref_table)?;
            encoder.str(field)?;
            encoder.u8(action_tag(key.on_delete));
            encoder.u8(action_tag(key.on_update));
        }
    }
    encoder.optional_bool(constraints.unique.as_ref())?;
    encoder.bool(constraints.auto_now);
    encoder.bool(constraints.auto_now_add);
    Ok(())
}

fn action_tag(action: FkAction) -> u8 {
    match action {
        FkAction::NoAction => 0,
        FkAction::Restrict => 1,
        FkAction::Cascade => 2,
        FkAction::SetNull => 3,
    }
}

fn encode_float(encoder: &mut Encoder, value: f64) -> Result<(), SchemaMigrationCanonicalError> {
    if !value.is_finite() {
        return Err(invalid("non-finite schema literal"));
    }
    encoder.u8(3);
    encoder
        .bytes
        .extend_from_slice(&value.to_bits().to_be_bytes());
    Ok(())
}

/// One `one_of` member; map keys are spelled by name and ordered by bytes.
fn encode_member(
    encoder: &mut Encoder,
    value: &DVal,
    dictionaries: &MigrationDictionaries,
    repo: &str,
    depth: usize,
) -> Result<(), SchemaMigrationCanonicalError> {
    if depth > MAX_DEPTH {
        return Err(invalid("schema literal nesting exceeds 64"));
    }
    match value {
        DVal::Null => encoder.u8(0),
        DVal::Bool(value) => {
            encoder.u8(1);
            encoder.bool(*value);
        }
        DVal::Int(value) => {
            encoder.u8(2);
            encoder.i64(*value);
        }
        DVal::Float(value) => encode_float(encoder, *value)?,
        DVal::String(value) => {
            encoder.u8(6);
            encoder.str(value)?;
        }
        DVal::Binary(value) => {
            encoder.u8(7);
            encoder.bytes(value)?;
        }
        DVal::Array(values) => {
            encoder.u8(8);
            encoder.count(values.len())?;
            for value in values {
                encode_member(encoder, value, dictionaries, repo, depth + 1)?;
            }
        }
        DVal::Map(members) => {
            let mut entries = Vec::with_capacity(members.len());
            for (field, value) in members {
                let name = dictionaries.for_repo(repo)?.resolve(*field)?;
                let mut encoded = Encoder::new();
                encode_member(&mut encoded, value, dictionaries, repo, depth + 1)?;
                entries.push((name, encoded.bytes));
            }
            entries.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
            encoder.u8(10);
            encoder.count(entries.len())?;
            for (name, bytes) in entries {
                encoder.str(name)?;
                encoder.bytes(&bytes)?;
            }
        }
        DVal::Uint(_) | DVal::Executable(_) | DVal::ReflectiveKey { .. } => {
            return Err(invalid("nonliteral schema literal"))
        }
    }
    Ok(())
}

fn encode_default(
    encoder: &mut Encoder,
    value: &FilterValue,
    depth: usize,
) -> Result<(), SchemaMigrationCanonicalError> {
    if depth > MAX_DEPTH {
        return Err(invalid("schema default nesting exceeds 64"));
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
        FilterValue::Float(value) => encode_float(encoder, *value)?,
        FilterValue::Binary(value) => {
            encoder.u8(4);
            encoder.bytes(value)?;
        }
        FilterValue::String(value) => {
            encoder.u8(5);
            encoder.str(value)?;
        }
        FilterValue::Array(values) => {
            encoder.u8(6);
            encoder.count(values.len())?;
            for value in values {
                encode_default(encoder, value, depth + 1)?;
            }
        }
        _ => return Err(invalid("non-literal schema default")),
    }
    Ok(())
}
