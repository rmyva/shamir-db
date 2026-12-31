//! The places of a type where a value of another wire type stands.

use super::dictionary::{numbered, numbers, Dictionary, Entry, Member, Ty};

#[derive(Clone)]
pub(in super::super) struct Place {
    /// `Type`, `Type.member`, `Enum::Variant` or `Enum::Variant.member`; one
    /// form of several is named after ` as `.
    pub(in super::super) name: String,
    pub(in super::super) ty: Ty,
    pub(in super::super) at: At,
}

#[derive(Clone)]
pub(in super::super) enum At {
    /// The place is the whole value.
    Whole,
    /// The payload of the variant with this number.
    Payload(u64),
    /// A member of the type, or of the payload of the variant with this number.
    Member {
        variant: Option<u64>,
        id: u64,
        member: Box<Member>,
    },
}

/// Every place of the type `name`.
pub(in super::super) fn places(dictionary: &Dictionary, name: &str) -> Result<Vec<Place>, String> {
    let entry = dictionary.entry(name);
    let shape = &entry.wire_shape;
    let mut out = Vec::new();
    let mut whole = |name: String, text: &str| -> Result<(), String> {
        let ty = Ty::parse(text)?;
        let at = At::Whole;
        out.push(Place { name, ty, at });
        Ok(())
    };
    if let Some(text) = &shape.written_as {
        whole(name.to_owned(), text)?;
        return Ok(out);
    }
    if !shape.one_of.is_empty() {
        for text in &shape.one_of {
            whole(format!("{name} as {text}"), text)?;
        }
        return Ok(out);
    }
    for (variant, forms) in &shape.bare {
        for text in forms.each() {
            let form = match forms.each() {
                [_] => String::new(),
                _ => format!(" as {text}"),
            };
            whole(format!("{name}::{variant}{form}"), text)?;
        }
    }
    match entry.kind.as_str() {
        "map" => whole(name.to_owned(), "TMap<String, u64>")?,
        "set" => whole(name.to_owned(), "TSet<String>")?,
        "newtype" => {
            let ty = only_member(name, &entry.fields)?.wire_type()?;
            let (name, at) = (name.to_owned(), At::Whole);
            out.push(Place { name, ty, at });
        }
        "struct" => members(dictionary, name, None, &entry.fields, &mut out)?,
        "enum" => variants(dictionary, name, entry, &mut out)?,
        other => return Err(format!("{name}: unknown kind {other}")),
    }
    Ok(out)
}

fn variants(
    dictionary: &Dictionary,
    name: &str,
    entry: &Entry,
    out: &mut Vec<Place>,
) -> Result<(), String> {
    for (id, variant) in numbers(entry) {
        let owner = format!("{name}::{}", variant.name);
        match variant.shape.as_str() {
            "unit" => {}
            "newtype" => out.push(Place {
                ty: only_member(&owner, &variant.fields)?.wire_type()?,
                name: owner,
                at: At::Payload(id),
            }),
            "struct" => members(dictionary, &owner, Some(id), &variant.fields, out)?,
            other => return Err(format!("{owner}: unknown shape {other}")),
        }
    }
    for (variant, (with, text)) in &entry.wire_shape.shared {
        let sibling = numbers(entry).find(|(_, numbered)| numbered.name == *with);
        let (id, _) = sibling.ok_or_else(|| format!("{name}: no variant {with} to share with"))?;
        out.push(Place {
            name: format!("{name}::{variant}"),
            ty: Ty::parse(text)?,
            at: At::Payload(id),
        });
    }
    Ok(())
}

fn members(
    dictionary: &Dictionary,
    owner: &str,
    variant: Option<u64>,
    members: &[Member],
    out: &mut Vec<Place>,
) -> Result<(), String> {
    for (id, member) in numbered(dictionary, members) {
        out.push(Place {
            name: format!("{owner}.{}", member.name),
            ty: member.wire_type()?,
            at: At::Member {
                variant,
                id,
                member: Box::new(member.clone()),
            },
        });
    }
    Ok(())
}

pub(in super::super) fn only_member<'m>(
    owner: &str,
    members: &'m [Member],
) -> Result<&'m Member, String> {
    match members {
        [member] => Ok(member),
        _ => Err(format!("{owner}: a newtype has exactly one member")),
    }
}
