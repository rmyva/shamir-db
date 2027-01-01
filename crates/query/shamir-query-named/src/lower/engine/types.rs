//! The dispatcher: every type of the tables, and the types with a rule of
//! their own.

use shamir_query_types::filter::MAX_FILTER_DEPTH;

use super::{object, scalar};
use crate::json::{Json, Members, Place};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::Wire;
use crate::tables::{Ty, TypeDef};
use crate::NamedError;

impl<'j> Lowering<'_, 'j> {
    /// The value of a place of type `ty`.
    pub(in crate::lower) fn value(
        &self,
        ty: &'static Ty,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        Ok(match ty {
            Ty::Bool => Wire::Bool(scalar::boolean(json, at)?),
            Ty::Unsigned(max) => Wire::U64(scalar::unsigned(json, *max, at)?),
            Ty::NonZeroText => match scalar::unsigned(json, u64::MAX, at)? {
                0 => return Err(at.refuse("expected a positive integer, found 0")),
                value => Wire::Decimal(value),
            },
            Ty::Signed => Wire::I64(scalar::signed(json, at)?),
            Ty::F32 => Wire::F32(scalar::float32(json, at)?),
            Ty::F64 => Wire::F64(scalar::float(json, at)?),
            Ty::Str => Wire::Str(scalar::text(json, at)?),
            Ty::Bytes => Wire::Bin(scalar::bytes(json, at)?),
            Ty::FixedBytes(len) => Wire::Bin(scalar::fixed_bytes(json, *len, at)?),
            Ty::ByteArray(len) => scalar::byte_array(json, *len, at)?,
            Ty::Option(inner) => match json {
                Json::Null if !inner.has_null() => Wire::Nil,
                _ => self.value(inner, json, at, scope)?,
            },
            Ty::List(item) => self.list(item, json, at, scope)?,
            Ty::Fixed(len, item) => {
                let found = json.as_array().map_or(0, <[Json]>::len);
                if found != *len {
                    return Err(at.refuse(format!("expected {len} elements, found {found}")));
                }
                self.list(item, json, at, scope)?
            }
            Ty::Named(name) => self.named(name, json, at, scope)?,
        })
    }

    fn list(
        &self,
        item: &'static Ty,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let items = json
            .as_array()
            .ok_or_else(|| at.refuse(format!("expected an array, found {}", json.kind())))?;
        let mut out = Vec::with_capacity(items.len());
        for (index, json) in items.iter().enumerate() {
            let scope = Scope {
                slot: index as u64,
                ..*scope
            };
            out.push(self.value(item, json, &at.index(index)?, &scope)?);
        }
        Ok(Wire::Array(out))
    }

    fn named(
        &self,
        name: &'static str,
        json: &'j Json,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        match name {
            "TableRef" => self.table_ref(json, at),
            "FieldTarget" => self.field_target(json, at, scope),
            "IdPath" => self.id_path(json, false, at, scope),
            "FieldName" => self.field_name(json, at, scope),
            "ReturningField" => self.returning_field(json, at, scope),
            "AggregateField" => self.aggregate_field(json, at, scope),
            "Filter" => self.filter(json, at, scope),
            "FilterValue" => self.filter_value(json, at, scope),
            "DVal" => self.literal(json, at, scope),
            "WriteDVal" => self.written(json, at, scope),
            "InsertRow" => Ok(Wire::Record(Box::new(self.written(json, at, scope)?))),
            "RequestId" => self.request_id(json, at),
            "Queries" => self.queries(json, at, scope),
            "OpAlias" => self.op_alias(json, at, scope),
            "SelectExpr" => {
                let scope = &scope.deeper(MAX_FILTER_DEPTH, at)?;
                self.enum_value(self.enumeration(name)?, json, at, scope)
            }
            "RecordId" => Ok(Wire::Str(scalar::record_id(json, at)?)),
            "NumDto" | "SelectExprValue" => self.scalar_variant(self.enumeration(name)?, json, at),
            _ => match self.tables.types.get(name) {
                Some(TypeDef::Struct(_)) => self.record(name, object(json, at)?, at, scope),
                Some(TypeDef::Enum(def)) => self.enum_value(def, json, at, scope),
                Some(TypeDef::Newtype(inner)) => self.value(inner, json, at, scope),
                None => Err(self.contradiction(name)),
            },
        }
    }

    /// A struct, by its own rule or by its table.
    pub(super) fn record(
        &self,
        name: &str,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        match name {
            "BatchRequest" => self.batch_request(members, at, scope),
            "SubBatchOp" => self.sub_batch(members, at, scope),
            "ForEachOp" => self.for_each(members, at, scope),
            "SubscribeOp" => self.subscribe(members, at, scope),
            "SubscriptionSource" => self.subscription_source(members, at, scope),
            "CallOp" => self.call(members, at, scope),
            "ReadQuery" => self.read_query(members, at, scope),
            _ => self.plain(name, members, at, scope),
        }
    }
}
