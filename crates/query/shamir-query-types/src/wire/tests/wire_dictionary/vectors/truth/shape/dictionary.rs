//! The dictionary as a reader of `WIRE_BODY_CODEC.md` sees it: numbers, wire
//! types and the closed `wire_shape` vocabulary.

use std::collections::BTreeMap;

use rmpv::Value;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_authorization::snapshot_json;

#[derive(Clone, Deserialize)]
pub(in super::super) struct Dictionary {
    pub(in super::super) types: BTreeMap<String, Entry>,
}

#[derive(Clone, Default, Deserialize)]
pub(in super::super) struct Entry {
    pub(in super::super) kind: String,
    #[serde(default)]
    pub(in super::super) serde: Vec<Fact>,
    #[serde(default)]
    pub(in super::super) reserved: Vec<u64>,
    #[serde(default)]
    pub(in super::super) fields: Vec<Member>,
    #[serde(default)]
    pub(in super::super) variants: Vec<Variant>,
    #[serde(default)]
    pub(in super::super) wire_shape: TypeShape,
}

#[derive(Clone, Deserialize)]
pub(in super::super) struct Variant {
    pub(in super::super) name: String,
    pub(in super::super) shape: String,
    pub(in super::super) id: Option<u64>,
    #[serde(default)]
    pub(in super::super) fields: Vec<Member>,
}

#[derive(Clone, Deserialize)]
pub(in super::super) struct Member {
    pub(in super::super) name: String,
    #[serde(rename = "type")]
    pub(in super::super) ty: String,
    #[serde(alias = "numeric_id")]
    pub(in super::super) id: Option<u64>,
    #[serde(default)]
    pub(in super::super) serde: Vec<Fact>,
    #[serde(default)]
    pub(in super::super) wire_shape: MemberShape,
    /// The value of the member where it is not there, as it is on the wire.
    #[serde(default)]
    pub(in super::super) default_value: Option<Json>,
}

#[derive(Clone, Deserialize)]
pub(in super::super) struct Fact {
    pub(in super::super) name: String,
    #[serde(default)]
    pub(in super::super) value: Option<String>,
}

/// `wire_shape` of a type.
#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(in super::super) struct TypeShape {
    #[serde(rename = "as")]
    pub(in super::super) written_as: Option<String>,
    pub(in super::super) one_of: Vec<String>,
    pub(in super::super) tagged: Option<Tagged>,
    pub(in super::super) bare: BTreeMap<String, Forms>,
    pub(in super::super) shared: BTreeMap<String, (String, String)>,
    pub(in super::super) split: BTreeMap<String, Vec<String>>,
    pub(in super::super) never: Vec<String>,
    pub(in super::super) only_in: BTreeMap<String, Vec<String>>,
}

/// The wire types of a bare variant: one, or a list where it has several.
#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub(in super::super) enum Forms {
    One(String),
    Several(Vec<String>),
}

impl Forms {
    pub(in super::super) fn each(&self) -> &[String] {
        match self {
            Self::One(text) => std::slice::from_ref(text),
            Self::Several(texts) => texts,
        }
    }
}

/// `wire_shape` of a member.
#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(in super::super) struct MemberShape {
    #[serde(rename = "as")]
    pub(in super::super) written_as: Option<String>,
    pub(in super::super) flatten: Option<u64>,
}

/// What follows the number of the variant, which is member 0 of the map.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in super::super) enum Tagged {
    /// The payload, as member 1.
    Payload,
    /// The members of the payload, numbered from 1.
    Members,
}

/// A wire type: a Rust type of the declarations, or one of `nil`, `never`,
/// `bin`, `binN`, `bin<T>`, `extN<T>`, `text<T>` and `field_key`.
#[derive(Clone, Debug, PartialEq)]
pub(in super::super) enum Ty {
    Name(String),
    Generic(String, Vec<Ty>),
    Array(Box<Ty>, usize),
    Tuple(Vec<Ty>),
}

impl Ty {
    pub(in super::super) fn parse(text: &str) -> Result<Ty, String> {
        let parsed: syn::Type =
            syn::parse_str(text).map_err(|error| format!("wire type `{text}`: {error}"))?;
        Self::of(&parsed).ok_or_else(|| format!("wire type `{text}` has an unknown form"))
    }

    fn of(ty: &syn::Type) -> Option<Ty> {
        Some(match ty {
            syn::Type::Tuple(tuple) => {
                Ty::Tuple(tuple.elems.iter().map(Self::of).collect::<Option<_>>()?)
            }
            syn::Type::Array(array) => {
                let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(len),
                    ..
                }) = &array.len
                else {
                    return None;
                };
                Ty::Array(Box::new(Self::of(&array.elem)?), len.base10_parse().ok()?)
            }
            syn::Type::Path(path) => {
                let last = path.path.segments.last()?;
                let name = last.ident.to_string();
                match &last.arguments {
                    syn::PathArguments::None => Ty::Name(name),
                    syn::PathArguments::AngleBracketed(list) => {
                        let arguments = list.args.iter().map(|argument| match argument {
                            syn::GenericArgument::Type(ty) => Self::of(ty),
                            _ => None,
                        });
                        Ty::Generic(name, arguments.collect::<Option<_>>()?)
                    }
                    syn::PathArguments::Parenthesized(_) => return None,
                }
            }
            _ => return None,
        })
    }

    /// Whether `name` stands anywhere in the type.
    pub(in super::super) fn mentions(&self, name: &str) -> bool {
        match self {
            Ty::Name(own) => own == name,
            Ty::Generic(head, arguments) => {
                head == name || arguments.iter().any(|ty| ty.mentions(name))
            }
            Ty::Array(item, _) => item.mentions(name),
            Ty::Tuple(items) => items.iter().any(|ty| ty.mentions(name)),
        }
    }

    /// `N` of `binN` and `extN`.
    pub(in super::super) fn number_after(name: &str, prefix: &str) -> Option<usize> {
        name.strip_prefix(prefix)?.parse().ok()
    }
}

impl Dictionary {
    pub(in super::super) fn load() -> Self {
        let json = snapshot_json().expect("the dictionary parses");
        Self::deserialize(json).expect("the dictionary keeps to the documented vocabulary")
    }

    pub(in super::super) fn entry(&self, name: &str) -> &Entry {
        self.types
            .get(name)
            .unwrap_or_else(|| panic!("the dictionary has no type {name}"))
    }

    /// Whether the type is never on the wire.
    pub(in super::super) fn is_never(&self, name: &str) -> bool {
        self.types
            .get(name)
            .is_some_and(|entry| entry.wire_shape.written_as.as_deref() == Some("never"))
    }
}

impl Member {
    /// The wire type of the member: the ordinary rule, unless `as` says otherwise.
    pub(in super::super) fn wire_type(&self) -> Result<Ty, String> {
        if let Some(text) = &self.wire_shape.written_as {
            return Ty::parse(text);
        }
        if fact(&self.serde, "with") == Some("serde_bytes") {
            return Ok(Ty::Name("bin".to_owned()));
        }
        Ty::parse(&self.ty)
    }

    /// Whether the encoder may leave the member out.
    pub(in super::super) fn may_be_skipped(&self) -> bool {
        has(&self.serde, "skip_serializing_if")
    }

    /// Whether the decoder may miss the member; serde reads a missing plain
    /// `Option` as `None`.
    pub(in super::super) fn may_be_missing(&self, container: &[Fact]) -> bool {
        has(&self.serde, "default")
            || has(container, "default")
            || self.ty.starts_with("Option<")
                && !has(&self.serde, "with")
                && !has(&self.serde, "deserialize_with")
    }

    /// Whether nil is a value of the member, other than its absence: in an
    /// option that is always written, and in an option of an option.
    pub(in super::super) fn has_nil(&self) -> Result<bool, String> {
        Ok(match self.wire_type()? {
            Ty::Generic(head, arguments) if head == "Option" => {
                let inner = arguments.first();
                let twice = matches!(inner, Some(Ty::Generic(inner, _)) if inner == "Option");
                twice || !self.may_be_skipped()
            }
            _ => false,
        })
    }

    /// What the member stands for where it is not there; a member that may be
    /// skipped is left out for this value.
    pub(in super::super) fn absent_value(&self) -> Result<Value, String> {
        if let Some(value) = &self.default_value {
            return raw(value);
        }
        let ty = self.wire_type()?;
        let head = match &ty {
            Ty::Name(name) | Ty::Generic(name, _) => name.as_str(),
            Ty::Array(..) | Ty::Tuple(_) => "",
        };
        Ok(match head {
            "Option" => Value::Nil,
            "bool" => Value::from(false),
            "u8" | "u16" | "u32" | "u64" | "usize" | "i64" => Value::from(0),
            "String" => Value::from(""),
            "Vec" | "TSet" => Value::Array(Vec::new()),
            "TMap" | "BTreeMap" => Value::Map(Vec::new()),
            _ => {
                return Err(format!(
                    "{ty:?} has no zero, a default needs `default_value`"
                ))
            }
        })
    }
}

/// JSON as MessagePack; the keys of a map are the numbers of members.
fn raw(value: &Json) -> Result<Value, String> {
    Ok(match value {
        Json::Null => Value::Nil,
        Json::Bool(value) => Value::from(*value),
        Json::Number(number) => match (number.as_u64(), number.as_i64()) {
            (Some(number), _) => Value::from(number),
            (None, Some(number)) => Value::from(number),
            (None, None) => return Err(format!("{number} is no integer")),
        },
        Json::String(text) => Value::from(text.as_str()),
        Json::Array(items) => Value::Array(items.iter().map(raw).collect::<Result<_, _>>()?),
        Json::Object(members) => {
            let mut map = BTreeMap::new();
            for (number, value) in members {
                let id: u64 = number
                    .parse()
                    .map_err(|_| format!("{number} is no number"))?;
                map.insert(id, raw(value)?);
            }
            let entries = map.into_iter().map(|(id, value)| (Value::from(id), value));
            Value::Map(entries.collect())
        }
    })
}

/// The numbered members of a map, a flattened struct expanded in its place.
pub(in super::super) fn numbered<'d>(
    dictionary: &'d Dictionary,
    members: &'d [Member],
) -> Vec<(u64, &'d Member)> {
    let mut out = Vec::new();
    for (position, member) in (0..).zip(members) {
        let Some(first) = member.wire_shape.flatten else {
            out.push((member.id.unwrap_or(position), member));
            continue;
        };
        let inner = numbered(dictionary, &dictionary.entry(&member.ty).fields);
        out.extend(inner.into_iter().map(|(id, member)| (first + id, member)));
    }
    out
}

/// The variants with their numbers.
pub(in super::super) fn numbers(entry: &Entry) -> impl Iterator<Item = (u64, &Variant)> {
    (0..)
        .zip(&entry.variants)
        .map(|(position, variant)| (variant.id.unwrap_or(position), variant))
}

fn has(facts: &[Fact], name: &str) -> bool {
    facts.iter().any(|fact| fact.name == name)
}

fn fact<'f>(facts: &'f [Fact], name: &str) -> Option<&'f str> {
    let found = facts.iter().find(|fact| fact.name == name)?;
    found.value.as_deref()
}
