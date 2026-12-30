//! Whether bytes of a codec are what the dictionary describes.

use std::collections::{BTreeMap, BTreeSet};

use rmpv::Value;

use super::dictionary::{numbered, numbers, Dictionary, Entry, Forms, Member, Tagged, Ty, Variant};
use super::places::only_member;

type Fit = Result<(), String>;

pub(in super::super) struct Reader<'d> {
    pub(in super::super) dictionary: &'d Dictionary,
}

impl Reader<'_> {
    /// One complete value of the type `name`.
    pub(in super::super) fn read(&self, name: &str, bytes: &[u8]) -> Fit {
        self.named(name, &decode(bytes)?, name)
    }

    /// One complete value of the wire type `text`.
    pub(in super::super) fn read_as(&self, text: &str, bytes: &[u8]) -> Fit {
        self.fits(&Ty::parse(text)?, &decode(bytes)?, text)
    }

    fn fits(&self, ty: &Ty, value: &Value, at: &str) -> Fit {
        match ty {
            Ty::Name(name) => self.plain(name, value, at),
            Ty::Tuple(items) if items.is_empty() => expect(value.is_nil(), "nil", value, at),
            Ty::Tuple(items) => {
                let values = array(value, Some(items.len()), at)?;
                let mut pairs = items.iter().zip(values);
                pairs.try_for_each(|(ty, value)| self.fits(ty, value, at))
            }
            Ty::Array(item, len) => {
                let mut values = array(value, Some(*len), at)?.iter();
                values.try_for_each(|value| self.fits(item, value, at))
            }
            Ty::Generic(head, arguments) => self.generic(head, arguments, value, at),
        }
    }

    fn generic(&self, head: &str, arguments: &[Ty], value: &Value, at: &str) -> Fit {
        match (head, arguments) {
            ("Option", [_]) if value.is_nil() => Ok(()),
            ("Option" | "Box", [inner]) => self.fits(inner, value, at),
            ("Vec" | "TSet", [item]) => {
                let mut values = array(value, None, at)?.iter();
                values.try_for_each(|value| self.fits(item, value, at))
            }
            ("TMap" | "BTreeMap", [key, item]) => {
                map(value, at)?.iter().try_for_each(|(name, value)| {
                    self.fits(key, name, &format!("{at} key"))?;
                    self.fits(item, value, &format!("{at}[{name}]"))
                })
            }
            ("text", [_]) => expect(value.is_str(), "text", value, at),
            ("bin", [content]) => {
                let bytes = value.as_slice().filter(|_| value.is_bin());
                let bytes = bytes.ok_or_else(|| mismatch("bin", value, at))?;
                self.fits(content, &decode(bytes)?, &format!("{at} bin"))
            }
            (head, [content]) => match (Ty::number_after(head, "ext"), value) {
                (Some(tag), Value::Ext(own, bytes)) if usize::try_from(*own) == Ok(tag) => {
                    self.fits(content, &decode(bytes)?, &format!("{at} {head}"))
                }
                _ => Err(mismatch(head, value, at)),
            },
            _ => Err(format!("{at}: unknown wire type {head}<...>")),
        }
    }

    fn plain(&self, name: &str, value: &Value, at: &str) -> Fit {
        let unsigned = |max: u64| value.as_u64().is_some_and(|value| value <= max);
        let fits = match name {
            "bool" => value.is_bool(),
            "u8" => unsigned(u8::MAX.into()),
            "u16" => unsigned(u16::MAX.into()),
            "u32" => unsigned(u32::MAX.into()),
            "u64" | "usize" => unsigned(u64::MAX),
            "i64" => value.as_i64().is_some(),
            "f32" => matches!(value, Value::F32(_)),
            "f64" => matches!(value, Value::F64(_)),
            "String" => value.is_str(),
            "nil" => value.is_nil(),
            "never" => false,
            "bin" => value.is_bin(),
            // A field id in as few little-endian bytes as hold it.
            "field_key" => {
                value.is_bin()
                    && matches!(value.as_slice(), Some(key) if matches!(key.len(), 1 | 2 | 4 | 8))
            }
            _ => match Ty::number_after(name, "bin") {
                Some(len) => value.is_bin() && value.as_slice().map(<[u8]>::len) == Some(len),
                None => return self.named(name, value, at),
            },
        };
        expect(fits, name, value, at)
    }

    fn named(&self, name: &str, value: &Value, at: &str) -> Fit {
        let types = &self.dictionary.types;
        let entry = types
            .get(name)
            .ok_or_else(|| format!("{at}: the dictionary has no type {name}"))?;
        let shape = &entry.wire_shape;
        if let Some(text) = &shape.written_as {
            return self.fits(&Ty::parse(text)?, value, at);
        }
        if !shape.one_of.is_empty() {
            return self.any(shape.one_of.iter(), value, at);
        }
        match entry.kind.as_str() {
            "struct" => self.members(name, &entry.fields, value, 0, at),
            "newtype" => self.fits(&only_member(name, &entry.fields)?.wire_type()?, value, at),
            "enum" => self.variant(name, entry, value, at),
            kind => Err(format!("{at}: {name} is a {kind}, no type of its own")),
        }
    }

    fn any<'t>(&self, texts: impl Iterator<Item = &'t String>, value: &Value, at: &str) -> Fit {
        let mut refusals = Vec::new();
        for text in texts {
            match self.fits(&Ty::parse(text)?, value, at) {
                Ok(()) => return Ok(()),
                Err(refusal) => refusals.push(refusal),
            }
        }
        Err(format!("{at}: {value} has no form of its own {refusals:?}"))
    }

    fn members(&self, owner: &str, members: &[Member], value: &Value, shift: u64, at: &str) -> Fit {
        let known: BTreeMap<u64, &Member> = numbered(self.dictionary, members)
            .into_iter()
            .map(|(id, member)| (id + shift, member))
            .collect();
        let mut seen = BTreeSet::new();
        for (number, value) in map(value, at)? {
            let id = number.as_u64().filter(|id| seen.insert(*id));
            let member = id.and_then(|id| known.get(&id));
            let member =
                member.ok_or_else(|| format!("{at}: {owner} has no member {number} there"))?;
            self.fits(
                &member.wire_type()?,
                value,
                &format!("{at}.{}", member.name),
            )?;
        }
        let absent = known
            .iter()
            .find(|(id, member)| !seen.contains(*id) && !member.may_be_skipped());
        match absent {
            Some((_, member)) => Err(format!(
                "{at}: {owner}.{} is absent, the dictionary says it is always written",
                member.name
            )),
            None => Ok(()),
        }
    }

    fn variant(&self, name: &str, entry: &Entry, value: &Value, at: &str) -> Fit {
        let shape = &entry.wire_shape;
        let of = |id: &Value| {
            let id = id.as_u64()?;
            let found = numbers(entry).find(|(number, _)| *number == id);
            found.map(|(_, variant)| variant)
        };
        if let Some(tagged) = shape.tagged {
            let parts = map(value, at)?;
            let head = parts.first().filter(|(key, _)| key.as_u64() == Some(0));
            let variant = head.and_then(|(_, id)| of(id));
            let variant = variant.ok_or_else(|| mismatch("a known tag first", value, at))?;
            return match (tagged, parts) {
                (Tagged::Payload, [_, (key, payload)]) if key.as_u64() == Some(1) => {
                    self.payload(name, variant, payload, at)
                }
                (Tagged::Payload, _) => Err(mismatch("a tag and a payload", value, at)),
                (Tagged::Members, [_, rest @ ..]) => self.tail(name, variant, rest, at),
                (Tagged::Members, []) => Err(mismatch("a tag", value, at)),
            };
        }
        if let Some(variant) = of(value) {
            return expect(variant.shape == "unit", "a unit variant", value, at);
        }
        if let Value::Map(parts) = value {
            if let [(id, payload)] = parts.as_slice() {
                if let Some(variant) = of(id) {
                    return self.payload(name, variant, payload, at).or_else(|refusal| {
                        let mut shared = shape.shared.values();
                        let shared = shared.find(|(with, _)| *with == variant.name);
                        let (_, text) = shared.ok_or(refusal)?;
                        self.fits(&Ty::parse(text)?, payload, at)
                    });
                }
            }
        }
        self.any(shape.bare.values().flat_map(Forms::each), value, at)
    }

    fn payload(&self, name: &str, variant: &Variant, value: &Value, at: &str) -> Fit {
        let owner = format!("{name}::{}", variant.name);
        let at = format!("{at}::{}", variant.name);
        match variant.shape.as_str() {
            "newtype" => {
                let ty = only_member(&owner, &variant.fields)?.wire_type()?;
                self.fits(&ty, value, &at)
            }
            "struct" => self.members(&owner, &variant.fields, value, 0, &at),
            _ => Err(mismatch("the bare number of a unit variant", value, &at)),
        }
    }

    /// The members of a payload after the number of its variant.
    fn tail(&self, name: &str, variant: &Variant, rest: &[(Value, Value)], at: &str) -> Fit {
        let rest = Value::Map(rest.to_vec());
        let owner = format!("{name}::{}", variant.name);
        match variant.shape.as_str() {
            "newtype" => {
                let inner = &only_member(&owner, &variant.fields)?.ty;
                let members = &self.dictionary.entry(inner).fields;
                self.members(inner, members, &rest, 1, at)
            }
            _ => self.members(&owner, &variant.fields, &rest, 1, at),
        }
    }
}

fn decode(bytes: &[u8]) -> Result<Value, String> {
    let mut rest = bytes;
    let value = rmpv::decode::read_value(&mut rest).map_err(|error| error.to_string())?;
    if rest.is_empty() {
        Ok(value)
    } else {
        Err("bytes after the value".to_owned())
    }
}

fn array<'v>(value: &'v Value, len: Option<usize>, at: &str) -> Result<&'v [Value], String> {
    match value {
        Value::Array(items) if len.is_none_or(|len| len == items.len()) => Ok(items),
        _ => Err(mismatch(&format!("an array of {len:?}"), value, at)),
    }
}

fn map<'v>(value: &'v Value, at: &str) -> Result<&'v [(Value, Value)], String> {
    match value {
        Value::Map(entries) => Ok(entries),
        _ => Err(mismatch("a map", value, at)),
    }
}

fn expect(fits: bool, wanted: &str, value: &Value, at: &str) -> Fit {
    if fits {
        Ok(())
    } else {
        Err(mismatch(wanted, value, at))
    }
}

fn mismatch(wanted: &str, value: &Value, at: &str) -> String {
    format!("{at}: the dictionary says {wanted}, the bytes say {value}")
}
