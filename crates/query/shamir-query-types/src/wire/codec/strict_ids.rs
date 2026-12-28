//! Strict streaming deserialization for indexed MessagePack identifiers.

use serde::de::Error as _;
use serde::de::{
    self, DeserializeSeed, EnumAccess, IgnoredAny, MapAccess, SeqAccess, VariantAccess, Visitor,
};
use serde::{Deserialize, Deserializer};
use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;

use super::entry::{
    context_member, field_display_name, infer_static_member, struct_display_name,
    variant_display_name,
};

/// Typed protocol failures returned by the MessagePack decode entry point.
#[derive(Debug, thiserror::Error)]
pub enum StrictIdsError<E> {
    /// MessagePack decoding failed for a reason unrelated to strict identifiers.
    #[error("MessagePack decoding failed: {0}")]
    Decode(E),
    /// An identifier used a signed, string, byte-string, or unknown unsigned marker/value.
    #[error("wire identifier must use an unsigned MessagePack integer")]
    InvalidIdentifier,
    /// An external enum map did not contain exactly one entry.
    #[error("wire enum map must contain exactly one entry")]
    MultipleEntries,
    /// The external enum value was neither a unit index nor a map.
    #[error("wire enum must be an unsigned unit index or map")]
    InvalidShape,
    /// A struct or struct-variant payload used positional array form.
    #[error("wire structs must use maps, not positional arrays")]
    PositionalStruct,
    /// Structured strict-decode refusal (task #2334): names the containing
    /// wire type, the offending member id, the static member name when the
    /// grammar knows it, the nesting path, and the refusal class — never an
    /// echo of untrusted bytes.
    #[error("{context}: {cause}")]
    Member {
        /// Containing wire type name (e.g. `BatchRequest`).
        type_name: &'static str,
        /// Wire member id that was refused.
        member: u64,
        /// Static member name from the grammar dictionary, when known.
        member_name: Option<&'static str>,
        /// Nesting path in the request grammar (e.g. `DbRequest.Execute.batch`).
        path: String,
        /// Preformatted `Type member 13 (name) at path` context line.
        context: String,
        /// Refusal class text; carries no body bytes.
        cause: String,
    },
}

impl<E> StrictIdsError<E> {
    /// Build a structured member refusal with the preformatted context line.
    pub fn member(
        type_name: &'static str,
        member: u64,
        member_name: Option<&'static str>,
        path: impl Into<String>,
        cause: impl Into<String>,
    ) -> Self {
        let path = path.into();
        let cause = cause.into();
        let name_suffix = member_name.map_or_else(String::new, |name| format!(" ({name})"));
        StrictIdsError::Member {
            type_name,
            member,
            member_name,
            context: format!("{type_name} member {member}{name_suffix} at {path}"),
            path,
            cause,
        }
    }
}

thread_local! {
    static LAST_IDENTIFIER: Cell<Option<u64>> = const { Cell::new(None) };
    /// Tolerant-reply mode of the decode running on this thread. It is set
    /// only inside [`TolerantReplyScope`], at the typed-reply payload
    /// boundary, and restored by its guard on every path; request decode,
    /// fault decode and the reply roots outside that boundary stay strict.
    static TOLERANT_REPLY: Cell<bool> = const { Cell::new(false) };
}

fn set_tolerant_reply(mode: bool) -> bool {
    TOLERANT_REPLY.with(|cell| cell.replace(mode))
}

fn tolerant_reply() -> bool {
    TOLERANT_REPLY.with(Cell::get)
}

/// True when the decode running on this thread sits inside a success-reply
/// payload boundary (#2618): hand-written visitors (the `BatchResponse`
/// member loop, the `RefStep` query-reference map) consult this to skip an
/// unknown member instead of refusing it. Request decode never sets the
/// flag, so the same visitors stay strict there.
pub(crate) fn tolerant_reply_scope() -> bool {
    tolerant_reply()
}

/// Reply-only scope (#2618): while it is alive, unknown members of structs
/// decoded on this thread are skipped, recursively, at any depth. Entered at
/// the typed-reply payload boundary — the same strict types keep refusing an
/// unknown member on the request side, and `DbResponse` fault decode and the
/// `BatchResponse` root stay strict. Repeated member ids, wrong member
/// types, missing required members, unknown variant ids, positional struct
/// form and nesting over the depth limit stay refused inside the scope.
/// Restores the previous mode on drop, so a panicked or nested decode cannot
/// leak the flag into later decodes.
pub(crate) struct TolerantReplyScope {
    previous: bool,
}

impl TolerantReplyScope {
    pub(crate) fn enter() -> Self {
        Self {
            previous: set_tolerant_reply(true),
        }
    }
}

impl Drop for TolerantReplyScope {
    fn drop(&mut self) {
        set_tolerant_reply(self.previous);
    }
}

struct ContextMap<'m, A> {
    inner: A,
    type_name: &'static str,
    fields: &'static [&'static str],
    member: &'m Cell<Option<u64>>,
    wrapped: &'m Cell<bool>,
    seen: Option<shamir_collections::TSet<u64>>,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for ContextMap<'_, A> {
    type Error = A::Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        LAST_IDENTIFIER.with(|cell| cell.set(None));
        if tolerant_reply() {
            // Reply mode (#2618): read the raw member id, refuse a repeated
            // id (known or unknown), replay a known id into the caller's
            // field-identifier seed, and drain an unknown member's whole
            // value with IgnoredAny — the nesting budget still applies to
            // its containers, so the depth limit counts them.
            loop {
                let raw = self
                    .inner
                    .next_key_seed(StrictSeed(PhantomData::<RawMemberId>))?;
                let RawMemberId(id) = match raw {
                    Some(id) => id,
                    None => return Ok(None),
                };
                let known = usize::try_from(id).is_ok_and(|index| index < self.fields.len());
                if let Some(seen) = &mut self.seen {
                    if !seen.insert(id) {
                        self.wrapped.set(true);
                        let name = field_display_name(self.fields, id);
                        let error = match name {
                            Some(name) => A::Error::duplicate_field(name),
                            None => A::Error::custom("duplicate receipt member"),
                        };
                        return Err(context_member(self.type_name, id, name, error));
                    }
                }
                self.member.set(Some(id));
                if known {
                    return seed
                        .deserialize(serde::de::value::U64Deserializer::<A::Error>::new(id))
                        .map(Some);
                }
                let _: IgnoredAny = self.inner.next_value()?;
            }
        }
        let result = self.inner.next_key_seed(StrictSeed(seed));
        match result {
            Ok(Some(key)) => {
                let id = LAST_IDENTIFIER.with(Cell::get);
                if let (Some(seen), Some(id)) = (&mut self.seen, id) {
                    if !seen.insert(id) {
                        self.wrapped.set(true);
                        let name = field_display_name(self.fields, id);
                        let error = match name {
                            Some(name) => A::Error::duplicate_field(name),
                            None => A::Error::custom("duplicate receipt member"),
                        };
                        return Err(context_member(self.type_name, id, name, error));
                    }
                }
                self.member.set(id);
                Ok(Some(key))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                self.wrapped.set(true);
                match LAST_IDENTIFIER.with(Cell::get) {
                    Some(id) => Err(context_member(
                        self.type_name,
                        id,
                        field_display_name(self.fields, id),
                        error,
                    )),
                    None => Err(error),
                }
            }
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let result = self.inner.next_value_seed(StrictSeed(seed));
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                self.wrapped.set(true);
                match self.member.get() {
                    Some(id) => Err(context_member(
                        self.type_name,
                        id,
                        field_display_name(self.fields, id),
                        error,
                    )),
                    None => Err(error),
                }
            }
        }
    }
    fn size_hint(&self) -> Option<usize> {
        self.inner.size_hint()
    }
}

struct StructMapVisitor<V> {
    inner: V,
    type_name: &'static str,
    fields: &'static [&'static str],
}

impl<'de, V: Visitor<'de>> Visitor<'de> for StructMapVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.expecting(f)
    }
    fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        let StructMapVisitor {
            inner,
            type_name,
            fields,
        } = self;
        let member = Cell::new(None);
        let wrapped = Cell::new(false);
        let result = inner.visit_map(ContextMap {
            inner: a,
            type_name,
            fields,
            member: &member,
            wrapped: &wrapped,
            // Unconditional duplicate detection (#2618): every struct under
            // StrictIds (requests and replies alike) refuses a repeated member
            // id, known or unknown. TSet::default() allocates only on first
            // insert — the same cost precedent the buffer-config types had.
            seen: Some(shamir_collections::TSet::default()),
        });
        match result {
            Err(error) if !wrapped.get() => {
                let cause = error.to_string();
                match infer_static_member(fields, &cause) {
                    Some((id, name)) => Err(context_member(type_name, id, Some(name), error)),
                    None => Err(error),
                }
            }
            other => other,
        }
    }
    fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<V::Value, A::Error> {
        Err(A::Error::custom("StrictIds: positional struct rejected"))
    }
}

/// Raw member id of a reply struct; the strict identifier rules (unsigned
/// marker only) still apply through `StrictIds::deserialize_identifier`.
struct RawMemberId(u64);

impl<'de> Deserialize<'de> for RawMemberId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawMemberId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned member identifier")
            }
            fn visit_u64<E: de::Error>(self, id: u64) -> Result<RawMemberId, E> {
                Ok(RawMemberId(id))
            }
        }
        deserializer.deserialize_identifier(V)
    }
}

struct ContextEnum<A> {
    inner: StrictEnum<A>,
    type_name: &'static str,
    variants: &'static [&'static str],
}

struct ContextVariant<A> {
    inner: A,
    type_name: &'static str,
    member: Option<u64>,
    variants: &'static [&'static str],
}

fn wrap_variant_context<E: de::Error>(
    type_name: &'static str,
    member: Option<u64>,
    variants: &'static [&'static str],
    error: E,
) -> E {
    match member {
        Some(member) => context_member(
            type_name,
            member,
            variant_display_name(variants, member),
            error,
        ),
        None => error,
    }
}

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for ContextEnum<A> {
    type Error = A::Error;
    type Variant = ContextVariant<StrictVariant<A::Variant>>;
    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let ContextEnum {
            inner,
            type_name,
            variants,
        } = self;
        LAST_IDENTIFIER.with(|cell| cell.set(None));
        match inner.variant_seed(seed) {
            Ok((id, variant)) => Ok((
                id,
                ContextVariant {
                    inner: variant,
                    type_name,
                    member: LAST_IDENTIFIER.with(Cell::get),
                    variants,
                },
            )),
            Err(error) => Err(wrap_variant_context(
                type_name,
                LAST_IDENTIFIER.with(Cell::get),
                variants,
                error,
            )),
        }
    }
}

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for ContextVariant<A> {
    type Error = A::Error;
    fn unit_variant(self) -> Result<(), Self::Error> {
        let ContextVariant {
            inner,
            type_name,
            member,
            variants,
        } = self;
        inner
            .unit_variant()
            .map_err(|error| wrap_variant_context(type_name, member, variants, error))
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        let ContextVariant {
            inner,
            type_name,
            member,
            variants,
        } = self;
        inner
            .newtype_variant_seed(seed)
            .map_err(|error| wrap_variant_context(type_name, member, variants, error))
    }
    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let ContextVariant {
            inner,
            type_name,
            member,
            variants,
        } = self;
        inner
            .tuple_variant(len, visitor)
            .map_err(|error| wrap_variant_context(type_name, member, variants, error))
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        let ContextVariant {
            inner,
            type_name,
            member,
            variants,
        } = self;
        inner
            .struct_variant(fields, visitor)
            .map_err(|error| wrap_variant_context(type_name, member, variants, error))
    }
}

/// Strict streaming wrapper that rejects non-unsigned identifiers and positional structs.
pub(crate) struct StrictIds<D>(D);

impl<D> StrictIds<D> {
    /// Wraps a deserializer with strict identifier and struct-shape checks.
    pub(crate) fn new(deserializer: D) -> Self {
        Self(deserializer)
    }
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for StrictIds<D> {
    type Error = D::Error;

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        struct Unsigned<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for Unsigned<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned integer identifier")
            }
            fn visit_u64<E: de::Error>(self, id: u64) -> Result<V::Value, E> {
                LAST_IDENTIFIER.with(|cell| cell.set(Some(id)));
                self.0.visit_u64(id)
            }
            fn visit_u128<E: de::Error>(self, id: u128) -> Result<V::Value, E> {
                if let Ok(id) = u64::try_from(id) {
                    LAST_IDENTIFIER.with(|cell| cell.set(Some(id)));
                }
                self.0.visit_u128(id)
            }
            fn visit_i8<E: de::Error>(self, _: i8) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: signed marker"))
            }
            fn visit_i16<E: de::Error>(self, _: i16) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: signed marker"))
            }
            fn visit_i32<E: de::Error>(self, _: i32) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: signed marker"))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: signed marker"))
            }
            fn visit_i128<E: de::Error>(self, _: i128) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: signed marker"))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: string"))
            }
            fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: string"))
            }
            fn visit_string<E: de::Error>(self, _: String) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: string"))
            }
            fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: bytes"))
            }
            fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: bytes"))
            }
            fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: bytes"))
            }
        }
        self.0.deserialize_any(Unsigned(visitor))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_struct(
            n,
            fields,
            StructMapVisitor {
                inner: visitor,
                type_name: struct_display_name(n, fields),
                fields,
            },
        )
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        n: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        struct EnumOnly<V> {
            inner: V,
            type_name: &'static str,
            variants: &'static [&'static str],
        }
        impl<'de, V: Visitor<'de>> Visitor<'de> for EnumOnly<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.inner.expecting(f)
            }
            fn visit_enum<A: EnumAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
                let EnumOnly {
                    inner,
                    type_name,
                    variants,
                } = self;
                inner.visit_enum(ContextEnum {
                    inner: StrictEnum(a),
                    type_name,
                    variants,
                })
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: string enum tag"))
            }
            fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<V::Value, E> {
                Err(E::custom("StrictIds: identifier rejected: string enum tag"))
            }
        }
        self.0.deserialize_enum(
            n,
            variants,
            EnumOnly {
                inner: visitor,
                type_name: n,
                variants,
            },
        )
    }

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_any(StrictVisitor(v))
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        v: V,
    ) -> Result<V::Value, D::Error> {
        struct Newtype<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for Newtype<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_newtype_struct<D: Deserializer<'de>>(
                self,
                d: D,
            ) -> Result<V::Value, D::Error> {
                self.0.visit_newtype_struct(StrictIds(d))
            }
        }
        self.0.deserialize_newtype_struct(n, Newtype(v))
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        struct OptionVisitor<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for OptionVisitor<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
                self.0.visit_none()
            }
            fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
                self.0.visit_unit()
            }
            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
                self.0.visit_some(StrictIds(d))
            }
        }
        self.0.deserialize_option(OptionVisitor(v))
    }
    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit(v)
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_unit_struct(n, v)
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_seq(StrictVisitor(v))
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple(n, StrictVisitor(v))
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        n: &'static str,
        l: usize,
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_tuple_struct(n, l, StrictVisitor(v))
    }
    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_map(StrictVisitor(v))
    }
    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_bool(v)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i8(v)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i16(v)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i32(v)
    }
    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i64(v)
    }
    fn deserialize_i128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_i128(v)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u8(v)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u16(v)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u32(v)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u64(v)
    }
    fn deserialize_u128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_u128(v)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_f32(v)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_f64(v)
    }
    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_char(v)
    }
    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_str(v)
    }
    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_string(v)
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_bytes(v)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_byte_buf(v)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_ignored_any(v)
    }
    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

struct StrictVisitor<V>(V);
impl<'de, V: Visitor<'de>> Visitor<'de> for StrictVisitor<V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(f)
    }
    fn visit_bool<E: de::Error>(self, value: bool) -> Result<V::Value, E> {
        self.0.visit_bool(value)
    }
    fn visit_i8<E: de::Error>(self, value: i8) -> Result<V::Value, E> {
        self.0.visit_i8(value)
    }
    fn visit_i16<E: de::Error>(self, value: i16) -> Result<V::Value, E> {
        self.0.visit_i16(value)
    }
    fn visit_i32<E: de::Error>(self, value: i32) -> Result<V::Value, E> {
        self.0.visit_i32(value)
    }
    fn visit_i64<E: de::Error>(self, value: i64) -> Result<V::Value, E> {
        self.0.visit_i64(value)
    }
    fn visit_i128<E: de::Error>(self, value: i128) -> Result<V::Value, E> {
        self.0.visit_i128(value)
    }
    fn visit_u8<E: de::Error>(self, value: u8) -> Result<V::Value, E> {
        self.0.visit_u8(value)
    }
    fn visit_u16<E: de::Error>(self, value: u16) -> Result<V::Value, E> {
        self.0.visit_u16(value)
    }
    fn visit_u32<E: de::Error>(self, value: u32) -> Result<V::Value, E> {
        self.0.visit_u32(value)
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<V::Value, E> {
        self.0.visit_u64(value)
    }
    fn visit_u128<E: de::Error>(self, value: u128) -> Result<V::Value, E> {
        self.0.visit_u128(value)
    }
    fn visit_f32<E: de::Error>(self, value: f32) -> Result<V::Value, E> {
        self.0.visit_f32(value)
    }
    fn visit_f64<E: de::Error>(self, value: f64) -> Result<V::Value, E> {
        self.0.visit_f64(value)
    }
    fn visit_char<E: de::Error>(self, value: char) -> Result<V::Value, E> {
        self.0.visit_char(value)
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<V::Value, E> {
        self.0.visit_str(value)
    }
    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<V::Value, E> {
        self.0.visit_borrowed_str(value)
    }
    fn visit_string<E: de::Error>(self, value: String) -> Result<V::Value, E> {
        self.0.visit_string(value)
    }
    fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<V::Value, E> {
        self.0.visit_bytes(value)
    }
    fn visit_borrowed_bytes<E: de::Error>(self, value: &'de [u8]) -> Result<V::Value, E> {
        self.0.visit_borrowed_bytes(value)
    }
    fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<V::Value, E> {
        self.0.visit_byte_buf(value)
    }
    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_none()
    }
    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_unit()
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<V::Value, D::Error> {
        self.0.visit_newtype_struct(StrictIds(deserializer))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_seq(StrictSeq(a))
    }
    fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(StrictMap(a))
    }
    fn visit_enum<A: EnumAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
        self.0.visit_enum(StrictEnum(a))
    }
    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<V::Value, D::Error> {
        self.0.visit_some(StrictIds(deserializer))
    }
}
struct StrictMap<A>(A);
impl<'de, A: MapAccess<'de>> MapAccess<'de> for StrictMap<A> {
    type Error = A::Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        s: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        self.0.next_key_seed(StrictSeed(s))
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, s: V) -> Result<V::Value, Self::Error> {
        self.0.next_value_seed(StrictSeed(s))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}
struct StrictSeq<A>(A);
impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for StrictSeq<A> {
    type Error = A::Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        s: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        self.0.next_element_seed(StrictSeed(s))
    }
    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}
struct StrictSeed<S>(S);
impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for StrictSeed<S> {
    type Value = S::Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        self.0.deserialize(StrictIds(d))
    }
}
struct StrictEnum<A>(A);
impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for StrictEnum<A> {
    type Error = A::Error;
    type Variant = StrictVariant<A::Variant>;
    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        s: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let (id, v) = self.0.variant_seed(StrictSeed(s))?;
        Ok((id, StrictVariant(v)))
    }
}
struct StrictVariant<A>(A);
impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for StrictVariant<A> {
    type Error = A::Error;
    fn unit_variant(self) -> Result<(), Self::Error> {
        self.0.unit_variant()
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, s: T) -> Result<T::Value, Self::Error> {
        self.0.newtype_variant_seed(StrictSeed(s))
    }
    fn tuple_variant<V: Visitor<'de>>(self, n: usize, v: V) -> Result<V::Value, Self::Error> {
        self.0.tuple_variant(n, StrictVisitor(v))
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Self::Error> {
        struct StructVariant<V>(V);
        impl<'de, V: Visitor<'de>> Visitor<'de> for StructVariant<V> {
            type Value = V::Value;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.expecting(f)
            }
            fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<V::Value, A::Error> {
                self.0.visit_map(StrictMap(a))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<V::Value, A::Error> {
                Err(A::Error::custom(
                    "StrictIds: positional struct variant rejected",
                ))
            }
        }
        self.0.struct_variant(fields, StructVariant(v))
    }
}
