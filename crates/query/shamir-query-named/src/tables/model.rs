//! What the tables say about a type.

use shamir_collections::TMap;

use super::Ty;
use crate::request::Wire;

/// The member that confirms an operation, or a request without operations.
pub(crate) const HMAC: &str = "hmac";

/// Whether what has these `fields` can be confirmed. The way back writes the word
/// for these, and the listener knows them by the same answer.
pub(crate) fn is_confirmed(fields: &[Field]) -> bool {
    fields.iter().any(|field| field.name == HMAC)
}

/// Every type a request or a reply can reach, by its name.
#[derive(Debug, Default)]
pub(crate) struct Tables {
    pub(crate) types: TMap<&'static str, TypeDef>,
}

#[derive(Debug)]
pub(crate) enum TypeDef {
    Struct(Vec<Field>),
    Enum(EnumDef),
    /// Written as its inner type.
    Newtype(Ty),
}

/// A member of a struct or of a struct variant.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Field {
    pub(crate) id: u64,
    pub(crate) name: &'static str,
    pub(crate) ty: Ty,
    /// What is written when the member is left out; `None`: it has to be
    /// written, unless its type is an option.
    pub(crate) default: Option<Fallback>,
    /// The value that is never written.
    pub(crate) skip: Option<Wire<'static>>,
    /// An option that has to be written, `null` included: leaving it out would
    /// do more than the author may have meant.
    pub(crate) required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Fallback {
    Value(Wire<'static>),
    /// The struct of this name with all of its own defaults.
    Struct(&'static str),
}

#[derive(Debug)]
pub(crate) struct EnumDef {
    pub(crate) form: EnumForm,
    pub(crate) variants: Vec<Variant>,
}

/// How the named form tells the variants apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnumForm {
    /// `"unit"` or `{"variant": payload}`.
    External,
    /// `{"<tag>": "variant", ...members}`.
    Tagged(&'static str),
    /// `{"<tag>": "variant", "<content>": payload}`.
    Adjacent {
        tag: &'static str,
        content: &'static str,
    },
    /// The payload alone.
    Untagged,
    /// On the wire `{0: number, 1: payload}`. What the named form makes of it
    /// depends on the reply.
    Envelope,
    /// On the wire the members stand in one map with the number, which is
    /// member 0; the named form is that of `Tagged`.
    Beside(&'static str),
}

#[derive(Debug)]
pub(crate) struct Variant {
    pub(crate) id: u64,
    pub(crate) name: &'static str,
    pub(crate) shape: Shape,
    pub(crate) fields: Vec<Field>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Unit,
    Newtype,
    Struct,
}

impl EnumDef {
    pub(crate) fn variant(&self, name: &str) -> Option<&Variant> {
        self.variants.iter().find(|variant| variant.name == name)
    }

    /// The variant the wire knows by `id`.
    pub(crate) fn numbered(&self, id: u64) -> Option<&Variant> {
        self.variants.iter().find(|variant| variant.id == id)
    }

    /// The names of the variants, for a refusal.
    pub(crate) fn names(&self) -> String {
        let names: Vec<&str> = self.variants.iter().map(|variant| variant.name).collect();
        names.join(", ")
    }
}

impl Tables {
    pub(crate) fn enumeration(&self, name: &str) -> Option<&EnumDef> {
        match self.types.get(name) {
            Some(TypeDef::Enum(def)) => Some(def),
            _ => None,
        }
    }

    pub(crate) fn fields(&self, name: &str) -> Option<&[Field]> {
        match self.types.get(name) {
            Some(TypeDef::Struct(fields)) => Some(fields),
            _ => None,
        }
    }

    /// Whether the payload of an operation is an object, whose members stand
    /// among those of the entry.
    pub(crate) fn has_members(&self, name: &str) -> bool {
        matches!(
            self.types.get(name),
            Some(TypeDef::Struct(_) | TypeDef::Enum(_))
        )
    }

    /// Whether the payload itself has the member that names the operation.
    pub(crate) fn declares(&self, name: &str, member: &str) -> bool {
        match self.types.get(name) {
            Some(TypeDef::Struct(fields)) => fields.iter().any(|field| field.name == member),
            Some(TypeDef::Enum(def)) => matches!(def.form, EnumForm::Tagged(tag) if tag == member),
            _ => false,
        }
    }
}
