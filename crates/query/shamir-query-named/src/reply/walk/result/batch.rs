//! The results of a body by alias. The wire knows the operations by their
//! slots; a slot the request does not have is refused (`decodeDbReply`).

use crate::json::Place;
use crate::reply::bytes::{member, Reader, Seen};
use crate::reply::walk::dictionary::Scope;
use crate::reply::walk::root::Walk;
use crate::reply::{BodyPlan, CallerId, OpKind, OpPlan, RootPlan};
use crate::tables::Ty;
use crate::NamedError;

const EDGE_KIND: Ty = Ty::Named("EdgeKind");

/// The member of a `SubscribeGrant` with the refusal.
const GRANT_ERROR: u64 = 3;

impl<'w> Walk<'w> {
    /// The correlation id as the caller wrote it; the reply only repeats it.
    pub(in crate::reply::walk) fn caller_id(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let repeated = reader.number(at)?;
        match self.plan.root() {
            RootPlan::Batch { id, .. } => match id {
                CallerId::Number(id) => self.out.unsigned(*id, at),
                CallerId::Text(id) => self.out.text(id, at),
            },
            _ => self.out.unsigned(repeated, at),
        }
    }

    pub(in crate::reply::walk) fn top_results(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let body = self.body(at)?;
        self.results(body, reader, at)
    }

    /// `{slot: result}` as `{alias: result}`. An operation whose result was not
    /// asked for, or that was skipped, is simply not there.
    fn results(
        &mut self,
        body: &'w BodyPlan,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        self.by_alias(body, reader, at, |walk, op, reader, at| {
            let scope = &walk.scope_of(op);
            walk.record("QueryResult", reader, at, scope)
        })
    }

    /// The value of a result: what it is, the operation says and the bytes do not.
    pub(in crate::reply::walk) fn result_value(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        match &self.answered(scope, at)?.kind {
            OpKind::Batch(body) => self.results(body, reader, at),
            OpKind::Loop(body) => {
                self.out.open_array(at)?;
                for turn in 0..reader.array_len(at)? {
                    self.results(body, reader, &at.index(turn)?)?;
                }
                self.out.close_array(at)
            }
            OpKind::Subscription => self.named("SubscriptionResultValue", reader, at, scope),
            // What a function returned, or the mark of a read that waits for a
            // write to become visible.
            OpKind::Read(_) | OpKind::Other { .. } => self.data(reader, at, scope),
        }
    }

    /// The answer to a `subscribe`. The wire marks it as a grant also when the
    /// subscription is refused; here the mark says what is the case.
    pub(in crate::reply::walk) fn grant(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let is_refused = member(*reader, GRANT_ERROR, at)?.is_some();
        self.out.open_object(at)?;
        self.out.key("subscriptionGrant", at)?;
        self.out.boolean(!is_refused, at)?;
        self.struct_members("SubscribeGrant", reader, at, scope)?;
        self.out.close_object(at)
    }

    /// One operation of a stage of the execution plan.
    pub(in crate::reply::walk) fn op_alias(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let op = operation(self.body(at)?, reader, at)?;
        self.out.text(&op.alias, at)
    }

    /// `{slot: {slot: kind}}`: which operation waited for which, and why.
    pub(in crate::reply::walk) fn edges(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        scope: &Scope<'w>,
    ) -> Result<(), NamedError> {
        let body = self.body(at)?;
        self.by_alias(body, reader, at, |walk, _, reader, at| {
            walk.by_alias(body, reader, at, |walk, _, reader, at| {
                walk.value(&EDGE_KIND, reader, at, scope)
            })
        })
    }

    /// An object keyed by aliases for a map keyed by slots.
    fn by_alias(
        &mut self,
        body: &'w BodyPlan,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
        write: impl Fn(&mut Self, &'w OpPlan, &mut Reader<'_>, &Place<'_>) -> Result<(), NamedError>,
    ) -> Result<(), NamedError> {
        let count = reader.map_len(at)?;
        let map = &mut self.out.open_user_map(at)?;
        let mut seen = Seen::default();
        for _ in 0..count {
            seen.insert(reader.clone().number(at)?, at)?;
            let op = operation(body, reader, at)?;
            let here = &at.key(&op.alias)?;
            self.out.user_key(map, &op.alias, here)?;
            write(self, op, reader, here)?;
        }
        self.out.close_user_map(map, at)
    }

    fn body(&self, at: &Place<'_>) -> Result<&'w BodyPlan, NamedError> {
        self.plan
            .body()
            .ok_or_else(|| at.refuse("the request of this plan is no batch"))
    }
}

/// The operation of the slot at the reader.
fn operation<'w>(
    body: &'w BodyPlan,
    reader: &mut Reader<'_>,
    at: &Place<'_>,
) -> Result<&'w OpPlan, NamedError> {
    let slot = reader.number(at)?;
    body.op(slot).ok_or_else(|| {
        at.refuse(format!(
            "the reply names the operation slot {slot}, and the request has {} operations",
            body.ops.len()
        ))
    })
}
