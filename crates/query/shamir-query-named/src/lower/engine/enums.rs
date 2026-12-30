//! Variants by the form the enum has in named data: a port of `lowerExternal`,
//! `lowerTagged` and the untagged rules of `lower-schema.ts`.

use super::object;
use crate::json::{clip, tagged, Json, Members, Place, Tagged};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{repository_of, Wire};
use crate::tables::{EnumDef, EnumForm, Shape, TypeDef, Variant};
use crate::NamedError;

impl<'j> Lowering<'_, 'j> {
    pub(in crate::lower) fn enumeration(&self, name: &str) -> Result<&'static EnumDef, NamedError> {
        self.tables
            .enumeration(name)
            .ok_or_else(|| self.contradiction(name))
    }

    pub(super) fn enum_value(
        &self,
        def: &'static EnumDef,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        match def.form {
            EnumForm::External => self.external(def, json, at, scope),
            EnumForm::Tagged(tag) => self.tagged_variant(def, tag, object(json, at)?, at, scope),
            EnumForm::Adjacent { tag, content } => {
                self.adjacent(def, tag, content, object(json, at)?, at, scope)
            }
            EnumForm::Untagged => self.by_its_member(def, json, at, scope),
            EnumForm::Envelope | EnumForm::Beside(_) => {
                Err(self.contradiction("an enum only replies have"))
            }
        }
    }

    /// A payload whose members stand among those of what carries it: a struct,
    /// or an enum with a tag.
    pub(in crate::lower) fn flattened(
        &self,
        name: &str,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        match self.tables.types.get(name) {
            Some(TypeDef::Struct(_)) => self.record(name, members, at, scope),
            Some(TypeDef::Enum(def)) => match def.form {
                EnumForm::Tagged(tag) => self.tagged_variant(def, tag, members, at, scope),
                EnumForm::Adjacent { tag, content } => {
                    self.adjacent(def, tag, content, members, at, scope)
                }
                EnumForm::External
                | EnumForm::Untagged
                | EnumForm::Envelope
                | EnumForm::Beside(_) => Err(self.contradiction(name)),
            },
            _ => Err(self.contradiction(name)),
        }
    }

    /// `"unit"`, or `{"variant": payload}`.
    fn external(
        &self,
        def: &'static EnumDef,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        if let Json::Str(name) = json {
            let variant = self.variant(def, name, at)?;
            return match variant.shape {
                Shape::Unit => Ok(Wire::U64(variant.id)),
                _ => Err(at.refuse(format!("{name:?} is written {{{name:?}: ...}}"))),
            };
        }
        let Some((name, payload)) = json.members().and_then(Members::single) else {
            return Err(at.refuse(format!(
                "expected one of {}, found {}",
                def.names(),
                json.kind()
            )));
        };
        let here = &at.key(name)?;
        let variant = self.variant(def, name, here)?;
        let payload = match (variant.shape, variant.fields.first()) {
            (Shape::Unit, _) => {
                return Err(at.refuse(format!("{name:?} is written as a string")));
            }
            (Shape::Newtype, Some(field)) => self.value(&field.ty, payload, here, scope)?,
            (Shape::Newtype, None) => return Err(self.contradiction(name)),
            (Shape::Struct, _) => {
                Wire::Map(self.members(&variant.fields, object(payload, here)?, here, scope)?)
            }
        };
        Ok(Wire::variant(variant.id, payload))
    }

    /// `{"<tag>": "variant", ...members}`.
    pub(in crate::lower) fn tagged_variant(
        &self,
        def: &'static EnumDef,
        tag: &'static str,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let variant = self.variant_by_tag(def, tag, members, at)?;
        let members = members.without_tag(tag);
        match variant.shape {
            Shape::Unit => {
                self.refuse_unknown(&[], members, at)?;
                Ok(Wire::U64(variant.id))
            }
            Shape::Struct => {
                let members = self.members(&variant.fields, members, at, scope)?;
                Ok(Wire::variant(variant.id, Wire::Map(members)))
            }
            Shape::Newtype => Err(self.contradiction(variant.name)),
        }
    }

    /// `{"<tag>": "variant", "<content>": payload}`. The payload is an
    /// operation: its field names belong to its own repository.
    fn adjacent(
        &self,
        def: &'static EnumDef,
        tag: &'static str,
        content: &'static str,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let variant = self.variant_by_tag(def, tag, members, at)?;
        self.refuse_unknown(&[], members.without_tag(tag).without_tag(content), at)?;
        let here = &at.key(content)?;
        let payload = members
            .get(content)
            .ok_or_else(|| here.refuse("the member is missing"))?;
        let field = variant
            .fields
            .first()
            .ok_or_else(|| self.contradiction(variant.name))?;
        let scope = &scope.in_repo(payload.members().and_then(repository_of));
        let payload = self.value(&field.ty, payload, here, scope)?;
        Ok(Wire::variant(variant.id, payload))
    }

    /// `{"member": value}`: the member tells the variant.
    fn by_its_member(
        &self,
        def: &'static EnumDef,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let names = || {
            let fields = def.variants.iter().flat_map(|variant| &variant.fields);
            let names: Vec<&str> = fields.map(|field| field.name).collect();
            names.join(", ")
        };
        let members = object(json, at)?;
        let Some((name, _)) = members.single() else {
            return Err(at.refuse(format!("expected exactly one of {}", names())));
        };
        let variant = def
            .variants
            .iter()
            .find(|variant| variant.fields.iter().any(|field| field.name == name));
        let Some(variant) = variant else {
            return Err(at.key(name)?.refuse(format!(
                "there is no member {:?}; expected one of {}",
                clip(name),
                names()
            )));
        };
        let members = self.members(&variant.fields, members, at, scope)?;
        Ok(Wire::variant(variant.id, Wire::Map(members)))
    }

    /// A scalar whose JSON type tells the variant: a port of
    /// `lowerUntaggedScalar`.
    pub(super) fn scalar_variant(
        &self,
        def: &'static EnumDef,
        json: &'j Json,
        at: &Place<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let float = ["Float", "F64"];
        let (names, payload): (&[&str], Wire<'j>) = match (json, tagged(json, at)?) {
            (Json::Null, _) => (&["Null"], Wire::Nil),
            (Json::Bool(value), _) => (&["Bool"], Wire::Bool(*value)),
            (Json::Str(text), _) => (&["String"], Wire::Str(text)),
            (Json::Int(value), _) => (&["Int"], Wire::I64(*value)),
            (_, Some(Tagged::Int(value))) => (&["Int"], Wire::I64(value)),
            (Json::Fraction(value), _) => (&float, Wire::F64(*value)),
            (_, Some(Tagged::Float(value))) if value.is_finite() => (&float, Wire::F64(value)),
            (Json::Whole(_), _) => return Err(self.ambiguous_number(at)),
            _ => return Err(self.no_literal(json, at)),
        };
        let variant = names
            .iter()
            .find_map(|name| def.variant(name))
            .ok_or_else(|| at.refuse(format!("expected {}, found {}", def.names(), json.kind())))?;
        Ok(match variant.shape {
            Shape::Unit => Wire::U64(variant.id),
            _ => Wire::variant(variant.id, payload),
        })
    }

    fn variant(
        &self,
        def: &'static EnumDef,
        name: &str,
        at: &Place<'_>,
    ) -> Result<&'static Variant, NamedError> {
        def.variant(name)
            .ok_or_else(|| at.refuse(format!("{:?} is not one of {}", clip(name), def.names())))
    }

    fn variant_by_tag(
        &self,
        def: &'static EnumDef,
        tag: &'static str,
        members: Members<'_>,
        at: &Place<'_>,
    ) -> Result<&'static Variant, NamedError> {
        let here = &at.key(tag)?;
        match members.get(tag) {
            Some(Json::Str(name)) => self.variant(def, name, here),
            Some(other) => Err(here.refuse(format!(
                "expected one of {}, found {}",
                def.names(),
                other.kind()
            ))),
            None => Err(here.refuse(format!(
                "the member is missing; expected one of {}",
                def.names()
            ))),
        }
    }
}
