//! Members of a struct by their declared types: a port of `readFieldMap`
//! (`typed-reply-shared.ts`) and `readStructPayload` (`root/payload.ts`).

use super::absence::Absence;
use crate::json::Place;
use crate::reply::bytes::{Entries, Reader};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::reply::{OpKind, OpPlan};
use crate::request::encode;
use crate::tables::{Fallback, Field, Ty};
use crate::NamedError;

/// The table of a reply, which stands under the name of the operation where
/// this is one of [`TABLE_OPS`].
const OP_TABLE: Ty = Ty::Named("OpTable");

/// A member the client does not pass on.
const UNSAID: Ty = Ty::Named("Unsaid");

/// A member no reply has any more; one that has it is refused.
const RETIRED: Ty = Ty::Named("Retired");

/// Operations whose reply names its table after them (`TABLE_OPS` in
/// `service-records.ts`).
const TABLE_OPS: [&str; 7] = [
    "describe_table",
    "get_table_schema",
    "set_table_schema",
    "add_schema_rule",
    "remove_schema_rule",
    "set_buffer_config",
    "alter_buffer_config",
];

impl<'w> Walk<'w> {
    pub(in crate::reply::walk) fn fields(
        &self,
        name: &str,
    ) -> Result<&'static [Field], NamedError> {
        self.tables
            .fields(name)
            .ok_or_else(|| self.contradiction(name))
    }

    /// A struct as an object.
    pub(in crate::reply::walk) fn record(
        &mut self,
        name: &str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        self.out.open_object(at)?;
        self.struct_members(name, reader, at, scope)?;
        self.out.close_object(at)
    }

    /// The members of a struct, into the object that is open.
    pub(in crate::reply::walk) fn struct_members(
        &mut self,
        name: &str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let fields = self.fields(name)?;
        let entries = Entries::open(reader, at)?;
        self.members(name, fields, entries, reader, at, scope)
    }

    /// The members that are left in `entries`. They keep the order of the wire;
    /// those it left out come last.
    pub(in crate::reply::walk) fn members(
        &mut self,
        owner: &str,
        fields: &'static [Field],
        mut entries: Entries,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        while let Some(number) = entries.next(reader, at)? {
            match fields.iter().find(|field| field.id == number) {
                Some(field)
                    if field.ty != UNSAID && !Absence::of(owner, field).drops(field, reader) =>
                {
                    self.member(field, reader, at, scope)?;
                }
                _ => reader.skip(at)?,
            }
        }
        for field in fields.iter().filter(|field| !entries.seen(field.id)) {
            self.absent(field, Absence::of(owner, field), at, scope)?;
        }
        Ok(())
    }

    fn member(
        &mut self,
        field: &'static Field,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let name = member_name(field, scope);
        let here = &at.key(name)?;
        self.out.key(name, here)?;
        self.value(&field.ty, reader, here, scope)
    }

    /// A member the wire left out.
    fn absent(
        &mut self,
        field: &'static Field,
        absence: Absence,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let name = member_name(field, scope);
        let here = &at.key(name)?;
        let unsaid = [UNSAID, RETIRED].contains(&field.ty);
        if unsaid || (absence == Absence::LeftOut && field.skip.is_some()) {
            return Ok(());
        }
        if field.ty == OP_TABLE {
            self.out.key(name, here)?;
            return self.table_of_request(here, scope);
        }
        if let Ty::Option(inner) = &field.ty {
            if absence != Absence::Null || matches!(**inner, Ty::Option(_)) {
                return Ok(());
            }
            self.out.key(name, here)?;
            return self.out.null(here);
        }
        match &field.default {
            Some(Fallback::Value(value)) => {
                self.out.key(name, here)?;
                let value = encode(value)?;
                self.value(&field.ty, &mut Reader::new(&value), here, scope)
            }
            Some(Fallback::Struct(_)) => Err(self.contradiction(name)),
            None => Err(here.refuse("the reply lacks this member")),
        }
    }

    /// The table a reply is about: its own word, else that of the request.
    pub(in crate::reply::walk) fn op_table(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        if reader.at_nil() {
            reader.nil(at)?;
            return self.table_of_request(at, scope);
        }
        self.out.text(reader.text(at)?, at)
    }

    pub(in crate::reply::walk) fn table_of_request(
        &mut self,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match scope.op.map(|op| &op.kind) {
            Some(OpKind::Other {
                subject: Some(table),
                ..
            }) => self.out.text(table, at),
            _ => Err(at.refuse("neither the reply nor the request names the table")),
        }
    }
}

fn member_name<'n>(field: &'static Field, scope: &Scope<'n>) -> &'n str {
    let named_after = |op: &&OpPlan| field.ty == OP_TABLE && TABLE_OPS.contains(&op.op);
    scope.op.filter(named_after).map_or(field.name, |op| op.op)
}
