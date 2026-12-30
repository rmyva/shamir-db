//! Typed replies in their public shape: a port of `typedRecord`
//! (`service-records.ts`).

use crate::json::Place;
use crate::reply::bytes::Reader;
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::engine::numbered;
use crate::reply::walk::root::Walk;
use crate::reply::OpKind;
use crate::tables::Ty;
use crate::NamedError;

impl<'w> Walk<'w> {
    /// The reply of a number (`read/receipts/typed_reply_id.rs`).
    pub(super) fn typed_reply(
        &mut self,
        number: u64,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let reply = numbered(self.enumeration("TypedReplyDto")?, number, at)?;
        let ty = match reply.fields.first().map(|field| &field.ty) {
            Some(Ty::Named(ty)) => *ty,
            _ => return Err(self.contradiction(reply.name)),
        };
        match reply.name {
            "ListSubscriptions" | "ListPublications" | "BufferConfig" | "DescribeTable" => {
                self.record(ty, reader, at, scope)
            }
            // The request knows the kind, so the reply is what the kind holds.
            "RepoReceipt" | "FunctionValidatorReceipt" | "SchemaReceipt" => {
                self.envelope(ty, reader, at, |walk, _, payload, reader| {
                    walk.value(payload, reader, at, scope)
                })
            }
            "AccessTree" => self.envelope(ty, reader, at, |walk, kind, payload, reader| {
                if kind == "access_tree" {
                    walk.under(kind, payload, reader, at, scope)
                } else {
                    walk.value(payload, reader, at, scope)
                }
            }),
            "ListDirectory" => self.envelope(ty, reader, at, |walk, target, entries, reader| {
                walk.under(target, entries, reader, at, scope)
            }),
            "BackupReceipt" => self.envelope(ty, reader, at, |walk, kind, payload, reader| {
                walk.out.open_object(at)?;
                walk.out.key("op_kind", at)?;
                walk.out.text(kind, at)?;
                walk.out.key("payload", at)?;
                walk.value(payload, reader, &at.key("payload")?, scope)?;
                walk.out.close_object(at)
            }),
            "ListIndexes" => {
                self.out.open_object(at)?;
                self.struct_members(ty, reader, at, scope)?;
                self.out.key("table", at)?;
                self.table_of_request(at, scope)?;
                self.out.key("repo", at)?;
                self.out.text(&self.answered(scope, at)?.repo, at)?;
                self.out.close_object(at)
            }
            "DictionaryReceipt" => self.dictionary_receipt(ty, reader, at, scope),
            // The others have a consumer of their own, which tells them by number.
            _ => {
                self.out.open_object(at)?;
                self.out.key("typedReply", at)?;
                self.out.unsigned(number, at)?;
                self.struct_members(ty, reader, at, scope)?;
                self.out.close_object(at)
            }
        }
    }

    /// `{name: value}`.
    fn under(
        &mut self,
        name: &'static str,
        ty: &'static Ty,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let here = &at.key(name)?;
        self.out.open_object(at)?;
        self.out.key(name, here)?;
        self.value(ty, reader, here, scope)?;
        self.out.close_object(at)
    }

    /// The answer of `interner_dump` and `interner_touch`. The TypeScript
    /// client also keeps the members under their numbers, for its own use; here
    /// the incarnation has its name instead.
    fn dictionary_receipt(
        &mut self,
        ty: &str,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let (kind, entries) = self.beside(self.enumeration(ty)?, reader, at)?;
        self.out.open_object(at)?;
        self.out.key(kind.name, at)?;
        self.subject(at, scope)?;
        self.members(ty, &kind.fields, entries, reader, at, scope)?;
        self.out.close_object(at)
    }

    /// The repository a dictionary was asked for.
    fn subject(&mut self, at: &Place<'_>, scope: &Scope<'w>) -> Result<(), NamedError> {
        match &self.answered(scope, at)?.kind {
            OpKind::Other {
                subject: Some(repo),
                ..
            } => self.out.text(repo, at),
            _ => Err(at.refuse("the request of this plan asks for no dictionary")),
        }
    }

    /// `[id, name]` of a dictionary.
    pub(in crate::reply::walk) fn dictionary_entry(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        if reader.array_len(at)? != 2 {
            return Err(at.refuse("an entry of a dictionary is an id and a name"));
        }
        self.out.open_array(at)?;
        self.out.unsigned(reader.number(at)?, at)?;
        self.out.text(reader.text(at)?, at)?;
        self.out.close_array(at)
    }

    /// The ids of the names a request registered, as `[name, id]`.
    pub(in crate::reply::walk) fn mappings(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let names = match &self.answered(scope, at)?.kind {
            OpKind::Other { names, .. } => names.as_slice(),
            _ => &[],
        };
        if reader.array_len(at)? != names.len() {
            return Err(at.refuse("the reply has another number of ids than the request has names"));
        }
        self.out.open_array(at)?;
        for name in names {
            self.out.open_array(at)?;
            self.out.text(name, at)?;
            self.out.unsigned(reader.number(at)?, at)?;
            self.out.close_array(at)?;
        }
        self.out.close_array(at)
    }
}
