//! Values of a reply: a tag becomes what it stands for. The server tags every
//! map of a user that looks like a tag, so no place has to be known.

use shamir_types::types::value::QueryValue;

use crate::json::{clip, tag_name, tagged, Json, Members, Place, Tagged};
use crate::NamedError;

/// What the `default` of a schema rule can hold beside literals; it stays the
/// object it is.
const RULE_EXPRESSIONS: [&str; 5] = ["$fn", "$ref", "$expr", "$cond", "$unnamed"];

/// The exact value of `json`.
pub(super) fn value(json: &Json, at: &Place<'_>) -> Result<QueryValue, NamedError> {
    Ok(match json {
        Json::Null => QueryValue::Null,
        Json::Bool(value) => QueryValue::Bool(*value),
        Json::Int(value) => QueryValue::Int(*value),
        Json::Fraction(value) | Json::Whole(value) => QueryValue::F64(*value),
        Json::Str(text) => QueryValue::Str(text.clone()),
        Json::Array(items) => QueryValue::List(list(items, at)?),
        Json::Object(_) => match tagged(json, at)? {
            Some(Tagged::Int(value)) => QueryValue::Int(value),
            Some(Tagged::Uint(value)) => QueryValue::from(value),
            // A record has no such numbers, so their text is all there is to say.
            Some(Tagged::Big(text) | Tagged::Dec(text)) => QueryValue::Str(text.to_owned()),
            Some(Tagged::Float(value)) => QueryValue::F64(value),
            Some(Tagged::Bin(bytes)) => QueryValue::Bin(bytes),
            Some(Tagged::Set) => {
                let items = json.get(tag_name::SET).and_then(Json::as_array);
                let items = list(items.unwrap_or_default(), &at.key(tag_name::SET)?)?;
                QueryValue::Set(items.into_iter().collect())
            }
            Some(Tagged::Map(map)) => members(map, &at.key(tag_name::MAP)?)?,
            None => {
                let lone = json.members().and_then(Members::single);
                let is_unknown =
                    |name: &str| name.starts_with('$') && !RULE_EXPRESSIONS.contains(&name);
                if let Some((name, _)) = lone.filter(|(name, _)| is_unknown(name)) {
                    return Err(at.refuse(format!("{:?} is no tag of a reply", clip(name))));
                }
                members(json, at)?
            }
        },
    })
}

fn list(items: &[Json], at: &Place<'_>) -> Result<Vec<QueryValue>, NamedError> {
    let items = items.iter().enumerate();
    items
        .map(|(index, item)| value(item, &at.index(index)?))
        .collect()
}

fn members(json: &Json, at: &Place<'_>) -> Result<QueryValue, NamedError> {
    let members = json.members().into_iter().flat_map(Members::iter);
    let values = members.map(|(name, json)| Ok((name.to_owned(), value(json, &at.key(name)?)?)));
    Ok(QueryValue::Map(values.collect::<Result<_, NamedError>>()?))
}
