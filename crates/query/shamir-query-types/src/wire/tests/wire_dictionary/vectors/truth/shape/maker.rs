//! Values made from the dictionary alone, as raw MessagePack: what a client
//! that knows nothing but the dictionary would send.

use std::collections::BTreeMap;

use rmpv::Value;

use super::dictionary::{numbered, numbers, Dictionary, Entry, Forms, Member, Tagged, Ty};
use super::places::{only_member, places, At, Place};

pub(in super::super) struct Maker<'d> {
    pub(in super::super) dictionary: &'d Dictionary,
}

/// The value to stand where the type of this name is mentioned.
pub(in super::super) type Put<'v> = Option<(&'v str, &'v Value)>;

impl Maker<'_> {
    /// A value of the wire type `ty`, with `put` in its place.
    pub(in super::super) fn build(&self, ty: &Ty, put: Put<'_>) -> Result<Value, String> {
        match ty {
            Ty::Name(name) => match put {
                Some((target, value)) if target == name => Ok(value.clone()),
                _ => self.named(name),
            },
            Ty::Tuple(items) if items.is_empty() => Ok(Value::Nil),
            Ty::Tuple(items) => {
                let items = items.iter().map(|ty| self.build(ty, put));
                Ok(Value::Array(items.collect::<Result<_, _>>()?))
            }
            Ty::Array(item, len) => Ok(Value::Array(vec![self.build(item, put)?; *len])),
            Ty::Generic(head, arguments) => self.generic(head, arguments, put),
        }
    }

    fn generic(&self, head: &str, arguments: &[Ty], put: Put<'_>) -> Result<Value, String> {
        match (head, arguments) {
            ("Option" | "Box", [inner]) => self.build(inner, put),
            ("Vec", [Ty::Name(item)]) if self.dictionary.is_never(item) => {
                Ok(Value::Array(Vec::new()))
            }
            ("Vec" | "TSet", [item]) => Ok(Value::Array(vec![self.build(item, put)?])),
            ("TMap" | "BTreeMap", [key, value]) => Ok(Value::Map(vec![(
                self.build(key, put)?,
                self.build(value, put)?,
            )])),
            ("text", [Ty::Name(what)]) => Ok(Value::from(match what.as_str() {
                "RecordId" => "1111111111111111",
                _ => "7",
            })),
            ("bin", [content]) => {
                let mut content = self.build(content, put)?;
                // A row is a map of fields, also where its value is the point.
                if arguments == [Ty::Name("DVal".to_owned())] {
                    content = Value::Map(vec![(Value::Binary(vec![1]), content)]);
                }
                Ok(Value::Binary(encode(&content)))
            }
            (head, [content]) => {
                let tag = Ty::number_after(head, "ext").and_then(|tag| i8::try_from(tag).ok());
                let tag = tag.ok_or_else(|| format!("unknown wire type {head}<_>"))?;
                Ok(Value::Ext(tag, encode(&self.build(content, put)?)))
            }
            _ => Err(format!("unknown wire type {head}<...>")),
        }
    }

    /// An ordinary value of a primitive or of a type of the dictionary. The
    /// integers need the full width of their type.
    fn named(&self, name: &str) -> Result<Value, String> {
        Ok(match name {
            "bool" => Value::from(true),
            "u8" => Value::from(200_u8),
            "u16" => Value::from(60_000_u16),
            "u32" => Value::from(4_000_000_000_u32),
            "u64" | "usize" => Value::from(1_u64 << 40),
            "i64" => Value::from(-7),
            "f32" => Value::F32(1.5),
            "f64" => Value::F64(1.5),
            "String" => Value::from("s"),
            "nil" => Value::Nil,
            "bin" => Value::Binary(vec![1, 2, 3]),
            "field_key" => Value::Binary(vec![1]),
            _ => match Ty::number_after(name, "bin") {
                Some(len) => Value::Binary(vec![9; len]),
                None if self.dictionary.types.contains_key(name) => self.of_type(name)?,
                None => return Err(format!("{name} is no type of the dictionary")),
            },
        })
    }

    fn of_type(&self, name: &str) -> Result<Value, String> {
        let entry = self.dictionary.entry(name);
        let shape = &entry.wire_shape;
        if let Some(text) = shape.written_as.as_ref().or(shape.one_of.first()) {
            return self.build(&Ty::parse(text)?, None);
        }
        match entry.kind.as_str() {
            "struct" => self.members(name, &entry.fields, None, None),
            "newtype" => {
                let member = only_member(name, &entry.fields)?;
                match member.ty.as_str() {
                    // Slots and field ids: 1 is valid for each of them.
                    "u64" => Ok(Value::from(1)),
                    _ => self.build(&member.wire_type()?, None),
                }
            }
            _ => self.ordinary_variant(name, entry),
        }
    }

    /// The last variant, unless another one fits more places.
    fn ordinary_variant(&self, name: &str, entry: &Entry) -> Result<Value, String> {
        let wanted = match name {
            "AccessReceiptDto" => "AccessTree",
            "DVal" => "String",
            "FieldTarget" => "Source",
            "NavStep" => "Field",
            "Pagination" => "Page",
            "QueryResultValue" => "Call",
            "QueryValue" => "Str",
            "VisibilityState" => "Visible",
            _ => entry.variants.last().map_or("", |last| last.name.as_str()),
        };
        self.variant(name, wanted)
    }

    /// An ordinary value of the variant `wanted`, whatever way it is written.
    pub(in super::super) fn variant(&self, name: &str, wanted: &str) -> Result<Value, String> {
        let entry = self.dictionary.entry(name);
        let shape = &entry.wire_shape;
        if let Some([text, ..]) = shape.bare.get(wanted).map(Forms::each) {
            return self.build(&Ty::parse(text)?, None);
        }
        let number = |wanted: &str| {
            let found = numbers(entry).find(|(_, variant)| variant.name == wanted);
            found.ok_or_else(|| format!("{name} has no variant {wanted:?}"))
        };
        if let Some((with, text)) = shape.shared.get(wanted) {
            let (id, _) = number(with)?;
            return wrap(entry, id, self.build(&Ty::parse(text)?, None)?);
        }
        let (id, variant) = number(wanted)?;
        let owner = format!("{name}::{wanted}");
        match variant.shape.as_str() {
            "unit" => Ok(unit(entry, id)),
            "newtype" => {
                let ty = only_member(&owner, &variant.fields)?.wire_type()?;
                wrap(entry, id, self.build(&ty, None)?)
            }
            _ => wrap(
                entry,
                id,
                self.members(&owner, &variant.fields, None, None)?,
            ),
        }
    }

    /// A value of the type `owner` with `value` at `place`; `None` leaves the
    /// member of the place out.
    pub(in super::super) fn put(
        &self,
        owner: &str,
        place: &Place,
        value: Option<Value>,
    ) -> Result<Value, String> {
        let entry = self.dictionary.entry(owner);
        match (&place.at, value) {
            (At::Whole, Some(value)) => Ok(value),
            (At::Payload(id), Some(value)) => wrap(entry, *id, value),
            (At::Member { variant, id, .. }, value) => {
                let (scope, members) = match variant {
                    None => (owner.to_owned(), &entry.fields),
                    Some(wanted) => {
                        let (_, variant) = numbers(entry)
                            .find(|(number, _)| number == wanted)
                            .ok_or_else(|| format!("{owner} has no variant {wanted}"))?;
                        (format!("{owner}::{}", variant.name), &variant.fields)
                    }
                };
                let left_out = value.is_none().then_some(*id);
                let value = value.map(|value| (*id, value));
                let map = self.members(&scope, members, value, left_out)?;
                match variant {
                    None => Ok(map),
                    Some(id) => wrap(entry, *id, map),
                }
            }
            (_, None) => Err(format!("{} is no member", place.name)),
        }
    }

    /// As [`Self::put`] with `sent` at the place, and the same value with
    /// `back` there instead: what a codec writes that turns the one into the
    /// other. `None` leaves the member out.
    pub(in super::super) fn put_both(
        &self,
        owner: &str,
        place: &Place,
        sent: Option<Value>,
        back: Option<Value>,
    ) -> Result<(Value, Value), String> {
        let sent = self.put(owner, place, sent)?;
        let mut written = sent.clone();
        exchange(self.dictionary.entry(owner), place, &mut written, back)
            .ok_or_else(|| format!("{} is no member of {sent}", place.name))?;
        Ok((sent, written))
    }

    /// The other values of the wire type `ty`: with every variant and every
    /// member of the types it names.
    pub(in super::super) fn others(&self, ty: &Ty) -> Vec<Value> {
        let types = self.dictionary.types.iter();
        let named = types.filter(|(name, _)| ty.mentions(name) && !self.dictionary.is_never(name));
        let mut out = Vec::new();
        for (name, entry) in named {
            let units = numbers(entry).filter(|(_, variant)| variant.shape == "unit");
            let mut values: Vec<Value> = units.map(|(id, _)| unit(entry, id)).collect();
            for place in places(self.dictionary, name).unwrap_or_default() {
                let sample = self.sample(&place);
                values.extend(sample.and_then(|value| self.put(name, &place, Some(value))));
            }
            let built = values
                .iter()
                .map(|value| self.build(ty, Some((name, value))));
            out.extend(built.filter_map(Result::ok));
        }
        out
    }

    /// Ordinary values of the type `owner` that use the retired number `id`,
    /// with contents of every kind behind it.
    pub(in super::super) fn retired(&self, owner: &str, id: u64) -> Result<Vec<Value>, String> {
        let entry = self.dictionary.entry(owner);
        let mut variants = entry.variants.iter();
        if entry.kind == "enum" && variants.all(|variant| variant.shape == "unit") {
            return Ok(vec![Value::from(id)]);
        }
        let contents = [
            Value::Nil,
            Value::from(true),
            Value::from(1),
            Value::from("s"),
            Value::Binary(vec![1]),
            Value::Array(Vec::new()),
            Value::Map(Vec::new()),
        ];
        let values = contents
            .into_iter()
            .map(|content| match entry.kind.as_str() {
                "struct" => self.members(owner, &entry.fields, Some((id, content)), None),
                _ => Ok(Value::Map(vec![(Value::from(id), content)])),
            });
        values.collect()
    }

    /// The map of the members that are always written, with `extra` added.
    fn members(
        &self,
        owner: &str,
        members: &[Member],
        extra: Option<(u64, Value)>,
        left_out: Option<u64>,
    ) -> Result<Value, String> {
        let mut map = BTreeMap::new();
        for (id, member) in numbered(self.dictionary, members) {
            if !member.may_be_skipped() {
                map.insert(id, self.member(owner, member)?);
            }
        }
        map.extend(extra);
        complete(owner, &mut map);
        if let Some(id) = left_out {
            map.remove(&id);
        }
        let entries = map.into_iter().map(|(id, value)| (Value::from(id), value));
        Ok(Value::Map(entries.collect()))
    }

    fn member(&self, owner: &str, member: &Member) -> Result<Value, String> {
        match known(&format!("{owner}.{}", member.name)) {
            Some(value) => Ok(value),
            None => self.build(&member.wire_type()?, None),
        }
    }

    /// An ordinary value for `place`.
    pub(in super::super) fn sample(&self, place: &Place) -> Result<Value, String> {
        known(&place.name).map_or_else(|| self.build(&place.ty, None), Ok)
    }
}

/// Members and variants that take only certain values of their type.
fn known(place: &str) -> Option<Value> {
    Some(match place {
        "CreateIndexOp.fts_tokenizer" => Value::from("unicode"),
        "CreateIndexOp.vector_metric" => Value::from("l2"),
        "CreateIndexOp.vector_quantization" => Value::from("sq8"),
        // The number of `ListOp::Indexes`.
        "ListIndexesReceipt.target" => Value::from(3),
        // Smaller numbers are `Int`.
        "DVal::Uint" | "QueryValue::Big as u64" => Value::from(u64::MAX),
        // An item is numbered by its place in the selection. The slots of a
        // `GroupBy` follow the items, so theirs stays 1.
        "SelectItem::Field.alias"
        | "SelectItem::Aggregate.alias"
        | "SelectItem::CountAll.alias"
        | "SelectItem::AggregateFn.alias"
        | "SelectItem::Function.alias"
        | "SelectItem::Expression.alias" => Value::from(0),
        // One more than `visible_through`.
        "VisibilityState::Pending.blocking_version" => Value::from((1_u64 << 40) + 1),
        _ => return None,
    })
}

/// A second value for a member that takes a few words only.
pub(in super::super) fn second_word(place: &str) -> Option<Value> {
    Some(Value::from(match place {
        "CreateIndexOp.fts_tokenizer" => "whitespace",
        "CreateIndexOp.vector_metric" => "dot",
        "CreateIndexOp.vector_quantization" => "SQ8",
        _ => return None,
    }))
}

/// The rules between the members of one map: what else a value needs for the
/// members it has.
fn complete(owner: &str, map: &mut BTreeMap<u64, Value>) {
    let is = |map: &BTreeMap<u64, Value>, id: u64, value: u64| {
        map.get(&id).and_then(Value::as_u64) == Some(value)
    };
    match owner {
        "SubscribeGrant" if !map.contains_key(&3) => {
            map.entry(2).or_insert(Value::from(7));
        }
        "SubscriptionPush" => {
            if map.contains_key(&3) {
                map.insert(0, Value::from(0));
            } else if map.contains_key(&4) {
                map.insert(0, Value::from(1));
            } else if is(map, 0, 0) {
                map.insert(3, Value::Binary(vec![1]));
            }
        }
        // A deletion carries no value.
        "SubscriptionRecord" if map.contains_key(&3) => {
            map.insert(1, Value::from(0));
        }
        "TransactionInfo" => {
            if map.contains_key(&2) {
                map.insert(1, Value::from(1));
            } else if map.contains_key(&8) {
                map.insert(1, Value::from(0));
            } else if is(map, 1, 0) {
                map.insert(8, Value::from(0));
            } else if is(map, 1, 2) {
                map.entry(6).or_insert(Value::from(5));
            }
        }
        // The trace and the column belong to `AmbiguousOutput`, a path to a repository.
        "WireFault" if map.contains_key(&4) || map.contains_key(&6) || is(map, 0, 13) => {
            map.insert(0, Value::from(13));
            map.entry(4).or_insert(Value::Array(vec![Value::from(1)]));
            map.entry(6).or_insert(Value::from(1));
        }
        "WireFault" if map.contains_key(&3) => {
            map.insert(2, Value::from(1));
        }
        _ => {}
    }
}

/// The value of a unit variant.
pub(in super::super) fn unit(entry: &Entry, id: u64) -> Value {
    match entry.wire_shape.tagged {
        None => Value::from(id),
        Some(_) => Value::Map(vec![(Value::from(0), Value::from(id))]),
    }
}

fn wrap(entry: &Entry, id: u64, payload: Value) -> Result<Value, String> {
    let id = Value::from(id);
    Ok(Value::Map(match entry.wire_shape.tagged {
        None => vec![(id, payload)],
        Some(Tagged::Payload) => vec![(Value::from(0), id), (Value::from(1), payload)],
        Some(Tagged::Members) => {
            let Value::Map(members) = payload else {
                return Err("the payload has no members to number from 1".to_owned());
            };
            let mut map = vec![(Value::from(0), id)];
            for (number, value) in members {
                let number = number.as_u64().ok_or("a member without a number")?;
                map.push((Value::from(number + 1), value));
            }
            map
        }
    }))
}

/// Put `back` in the place of a member of `value`, or take the member out.
fn exchange(entry: &Entry, place: &Place, value: &mut Value, back: Option<Value>) -> Option<()> {
    let At::Member { variant, id, .. } = &place.at else {
        return None;
    };
    let (members, id) = match (variant, entry.wire_shape.tagged) {
        (None, _) => (value, *id),
        (Some(_), Some(Tagged::Members)) => (value, *id + 1),
        (Some(_), tagged) => {
            let Value::Map(parts) = value else {
                return None;
            };
            let at = usize::from(tagged.is_some());
            (&mut parts.get_mut(at)?.1, *id)
        }
    };
    let Value::Map(members) = members else {
        return None;
    };
    members.retain(|(number, _)| number.as_u64() != Some(id));
    if let Some(back) = back {
        let after = members
            .iter()
            .position(|(number, _)| number.as_u64() > Some(id));
        members.insert(after.unwrap_or(members.len()), (Value::from(id), back));
    }
    Some(())
}

pub(in super::super) fn encode(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, value).expect("a value encodes into memory");
    out
}
