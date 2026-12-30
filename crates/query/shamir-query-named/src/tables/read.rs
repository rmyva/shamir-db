//! Reading the two texts and applying the overrides, once.

use std::sync::LazyLock;

use super::overrides::{Change, OVERRIDES};
use super::{defaults, EnumDef, EnumForm, Field, Shape, Tables, Ty, TypeDef, Variant};
use crate::{NamedError, NamedErrorKind};

pub(crate) const WIRE_TEXT: &str = include_str!("text/wire.txt");

/// Written by hand: a type here takes the place of one in the generated text.
pub(crate) const REPLY_TEXT: &str = include_str!("text/replies.txt");

static TABLES: LazyLock<Result<Tables, String>> = LazyLock::new(|| {
    let mut tables = parse_text(WIRE_TEXT)?;
    tables.types.extend(parse_text(REPLY_TEXT)?.types);
    for change in OVERRIDES {
        apply(&mut tables, change.owner, &change.change).ok_or_else(|| {
            let (owner, reason) = (change.owner, change.reason);
            format!("an override of {owner} does not apply: {reason}")
        })?;
    }
    Ok(tables)
});

/// The tables of this crate.
pub(crate) fn tables() -> Result<&'static Tables, NamedError> {
    TABLES
        .as_ref()
        .map_err(|error| NamedError::new(NamedErrorKind::Internal, "$", error.as_str()))
}

/// Read one text as it is, without the overrides. Lines that start with `#`
/// and empty lines say nothing.
pub(crate) fn parse_text(text: &'static str) -> Result<Tables, String> {
    let mut tables = Tables::default();
    let mut current = None;
    let said = |line: &&str| !line.is_empty() && !line.starts_with('#');
    for line in text.lines().filter(said) {
        read_line(line, &mut tables, &mut current)
            .ok_or_else(|| format!("table line {line:?} is not understood"))?;
    }
    Ok(tables)
}

fn read_line(
    line: &'static str,
    tables: &mut Tables,
    current: &mut Option<&'static str>,
) -> Option<()> {
    let mut parts = line.split(" | ");
    let mut head = parts.next()?.split(' ');
    let fields = || -> Option<Vec<Field>> { parts.map(parse_member).collect() };
    match (head.next()?, head.next()?) {
        ("struct", name) => {
            tables.types.insert(name, TypeDef::Struct(fields()?));
        }
        ("newtype", name) => {
            let inner = fields()?.pop()?.ty;
            tables.types.insert(name, TypeDef::Newtype(inner));
        }
        ("enum", name) => {
            let form = enum_form(head)?;
            let variants = Vec::new();
            tables
                .types
                .insert(name, TypeDef::Enum(EnumDef { form, variants }));
            *current = Some(name);
        }
        ("-", id) => {
            let variant = Variant {
                id: id.parse().ok()?,
                name: head.next()?,
                shape: match head.next()? {
                    "unit" => Shape::Unit,
                    "newtype" => Shape::Newtype,
                    "struct" => Shape::Struct,
                    _ => return None,
                },
                fields: fields()?,
            };
            match tables.types.get_mut((*current)?)? {
                TypeDef::Enum(def) => def.variants.push(variant),
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(())
}

fn enum_form(facts: impl Iterator<Item = &'static str>) -> Option<EnumForm> {
    let mut form = EnumForm::External;
    for fact in facts {
        form = match (fact.split_once('='), form) {
            (None, EnumForm::External) if fact == "untagged" => EnumForm::Untagged,
            (None, EnumForm::External) if fact == "envelope" => EnumForm::Envelope,
            (Some(("beside", tag)), EnumForm::External) => EnumForm::Beside(tag),
            (Some(("tag", tag)), EnumForm::External) => EnumForm::Tagged(tag),
            (Some(("content", content)), EnumForm::Tagged(tag)) => {
                EnumForm::Adjacent { tag, content }
            }
            _ => return None,
        };
    }
    Some(form)
}

/// Serde adapters whose wire form is that of the declared type. One that is not
/// known here is an error: it may write something else.
const PLAIN_ADAPTERS: [&str; 11] = [
    "bytes_as_bin",
    "crate::wire::scalars::checksum32",
    "crate::wire::scalars::checksum32::option",
    "id_as_base58_string",
    "opt_bytes_as_bin",
    "reply_predecessor",
    "serde_bytes",
    "pagination_key",
    "opt_record_id_base58",
    "crate::wire::record_id_string",
    "crate::wire::record_id_string::option",
];

/// Read `id name type [facts]`. The fact `required` stands in overrides only.
pub(crate) fn parse_member(text: &'static str) -> Option<Field> {
    let mut parts = text.split(' ');
    let id = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let ty = parts.next()?;
    let facts = parts.next().unwrap_or_default();
    let mut field = Field {
        id,
        name,
        ty: Ty::parse(ty)?,
        default: None,
        skip: None,
        required: false,
    };
    for fact in facts.split(';').filter(|fact| !fact.is_empty()) {
        match fact.split_once('=') {
            None if fact == "default" => field.default = Some(defaults::of_type(&field.ty)?),
            None if fact == "required" => field.required = true,
            Some(("default", function)) => {
                field.default = Some(defaults::of_function(function)?);
            }
            Some(("skip", predicate)) => field.skip = Some(defaults::skipped(predicate)?),
            Some(("with", "record_id_wire")) => field.ty = Ty::FixedBytes(16),
            Some(("with", "scope_table_wire")) => field.ty = Ty::Named("Scopes"),
            Some(("with", "nonzero_u64_wire")) => {
                field.ty = Ty::Option(Box::new(Ty::NonZeroText));
            }
            Some(("with", adapter)) if PLAIN_ADAPTERS.contains(&adapter) => {}
            _ => return None,
        }
    }
    Some(field)
}

fn apply(tables: &mut Tables, owner: &str, change: &Change) -> Option<()> {
    if let Change::Tag(tag) = change {
        match tables.types.get_mut(owner)? {
            TypeDef::Enum(def) => def.form = EnumForm::Tagged(tag),
            _ => return None,
        }
        return Some(());
    }
    if let Change::Flatten { from, first } = change {
        let inner = tables.fields(from)?.to_vec();
        let fields = fields_of(tables, owner)?;
        fields.extend(inner.into_iter().map(|field| Field {
            id: field.id + first,
            ..field
        }));
        return Some(());
    }
    let fields = fields_of(tables, owner)?;
    match change {
        Change::Add(member) => fields.push(parse_member(member)?),
        Change::Set(member) => {
            let member = parse_member(member)?;
            let place = fields.iter_mut().find(|field| field.id == member.id)?;
            *place = member;
        }
        Change::Drop(id) => {
            let position = fields.iter().position(|field| field.id == *id)?;
            fields.remove(position);
        }
        Change::Tag(_) | Change::Flatten { .. } => return None,
    }
    fields.sort_by_key(|field| field.id);
    Some(())
}

/// The members of `Type` or of `Enum::variant`.
fn fields_of<'t>(tables: &'t mut Tables, owner: &str) -> Option<&'t mut Vec<Field>> {
    let (name, variant) = match owner.split_once("::") {
        Some((name, variant)) => (name, Some(variant)),
        None => (owner, None),
    };
    match (tables.types.get_mut(name)?, variant) {
        (TypeDef::Struct(fields), None) => Some(fields),
        (TypeDef::Enum(def), Some(variant)) => def
            .variants
            .iter_mut()
            .find(|candidate| candidate.name == variant)
            .map(|variant| &mut variant.fields),
        _ => None,
    }
}
