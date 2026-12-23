//! Documents of table definitions and schema rules.

use serde::Deserialize;
use serde_json::Number;
use shamir_client::NamedBuildError;
use shamir_query_builder::ddl::schema::field;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::literal_dval;
use shamir_query_types::admin::{FieldRuleDto, FkAction, Retention};

use crate::shell::commands::data::document::{FieldPath, Literal, Tree};

/// One schema rule: `{"path": "email", "type": "string", "required": true}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct RuleDoc {
    path: FieldPath,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    nullable: bool,
    #[serde(default)]
    unsigned: bool,
    #[serde(default)]
    unique: bool,
    #[serde(default)]
    auto_now: bool,
    #[serde(default)]
    auto_now_add: bool,
    #[serde(default)]
    min: Option<Number>,
    #[serde(default)]
    max: Option<Number>,
    #[serde(default)]
    len: Option<u64>,
    #[serde(default)]
    min_len: Option<u64>,
    #[serde(default)]
    max_len: Option<u64>,
    #[serde(default)]
    array_of: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    scalar: Option<String>,
    #[serde(default)]
    one_of: Option<Vec<Tree>>,
    #[serde(default)]
    default: Option<Literal>,
    #[serde(default)]
    foreign_key: Option<ForeignKeyDoc>,
    #[serde(default)]
    compare: Option<CompareDoc>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForeignKeyDoc {
    table: String,
    field: String,
    #[serde(default)]
    on_delete: Option<FkAction>,
    #[serde(default)]
    on_update: Option<FkAction>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompareDoc {
    other: FieldPath,
    op: String,
}

/// The rules of `schema set`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct SchemaDoc {
    pub(super) rules: Vec<RuleDoc>,
    #[serde(default)]
    pub(super) expected_version: Option<u64>,
}

/// The options of `table create`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::shell) struct TableDoc {
    #[serde(default)]
    pub(super) schema: Vec<RuleDoc>,
    #[serde(default)]
    pub(super) retention: Option<Retention>,
}

pub(super) fn lower_rules(
    rules: &[RuleDoc],
    scope: &dyn FieldResolver,
) -> Result<Vec<FieldRuleDto>, NamedBuildError> {
    rules.iter().map(|rule| rule.lower(scope)).collect()
}

impl RuleDoc {
    pub(super) fn lower(&self, scope: &dyn FieldResolver) -> Result<FieldRuleDto, NamedBuildError> {
        let mut rule = field(self.path.0.clone()).type_tag(self.kind.clone());
        if self.required {
            rule = rule.required();
        }
        if self.nullable {
            rule = rule.nullable();
        }
        if self.unsigned {
            rule = rule.unsigned();
        }
        if self.unique {
            rule = rule.unique();
        }
        if self.auto_now {
            rule = rule.auto_now();
        }
        if self.auto_now_add {
            rule = rule.auto_now_add();
        }
        if let Some(min) = &self.min {
            rule = match min.as_i64() {
                Some(min) => rule.min(min),
                None => rule.min_f64(float_bound(min)?),
            };
        }
        if let Some(max) = &self.max {
            rule = match max.as_i64() {
                Some(max) => rule.max(max),
                None => rule.max_f64(float_bound(max)?),
            };
        }
        if let Some(len) = self.len {
            rule = rule.len(len);
        }
        if let Some(len) = self.min_len {
            rule = rule.min_len(len);
        }
        if let Some(len) = self.max_len {
            rule = rule.max_len(len);
        }
        if let Some(tag) = &self.array_of {
            rule = rule.array_of(tag.clone());
        }
        if let Some(kind) = &self.format {
            rule = rule.format(kind.clone());
        }
        if let Some(name) = &self.scalar {
            rule = rule.scalar(name.clone());
        }
        if let Some(values) = &self.one_of {
            let members = values
                .iter()
                .map(|value| literal_dval(&value.0, scope))
                .collect::<Result<Vec<_>, _>>()?;
            rule = rule.one_of(members);
        }
        if let Some(value) = &self.default {
            rule = rule.default(value.0.clone());
        }
        if let Some(key) = &self.foreign_key {
            rule = rule.foreign_key_with_actions(
                key.table.clone(),
                key.field.clone(),
                key.on_delete.unwrap_or(FkAction::Restrict),
                key.on_update.unwrap_or(FkAction::NoAction),
            );
        }
        if let Some(compare) = &self.compare {
            rule = rule.compare(compare.other.0.clone(), compare.op.clone());
        }
        Ok(rule.build(scope)?)
    }
}

/// A bound that is not a signed 64-bit integer: a float, never a rounded
/// integer.
fn float_bound(bound: &Number) -> Result<f64, NamedBuildError> {
    bound
        .as_f64()
        .filter(|_| !bound.is_u64())
        .ok_or_else(|| NamedBuildError::Other(format!("{bound} is out of the 64-bit signed range")))
}
