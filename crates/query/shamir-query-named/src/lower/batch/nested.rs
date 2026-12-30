//! Nested bodies: `SubBatchOp` and `ForEachOp`. The values around a body are
//! evaluated outside of it; the body sees only its own bindings.

use super::Params;
use crate::json::{Json, Members, Place};
use crate::lower::engine::{object, text};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{Key, Wire};
use crate::NamedError;

impl<'j> Lowering<'_, 'j> {
    /// `{batch, bind}` -> `{0: batch, 1: {slot: value}}` (`sub_batch_op.rs`).
    pub(in crate::lower) fn sub_batch(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        self.refuse_unknown(self.fields("SubBatchOp")?, members, at)?;
        let (params, bound) = match members.get("bind") {
            None => (Params::default(), Vec::new()),
            Some(bind) => {
                let at = &at.key("bind")?;
                let bind = object(bind, at)?;
                let params = Params::of(bind, at)?;
                let mut bound = Vec::new();
                for ((name, value), slot) in bind.iter().zip(0..) {
                    let value = self.filter_value(value, &at.key(name)?, scope)?;
                    bound.push((Key::Id(slot), value));
                }
                (params, bound)
            }
        };
        let mut out = vec![(Key::Id(0), self.body(members, "batch", &params, at, scope)?)];
        if !bound.is_empty() {
            out.push((Key::Id(1), Wire::Map(bound)));
        }
        Ok(Wire::Map(out))
    }

    /// `{over, bind_row, for_each}` -> `{0: over, 1: slot, 2: batch}`
    /// (`for_each_op.rs`).
    pub(in crate::lower) fn for_each(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        self.refuse_unknown(self.fields("ForEachOp")?, members, at)?;
        let at_over = &at.key("over")?;
        let over = members.get("over").ok_or_else(|| missing(at_over))?;
        let over = self.filter_value(over, at_over, scope)?;
        let at_row = &at.key("bind_row")?;
        let row = members.get("bind_row").ok_or_else(|| missing(at_row))?;
        let params = Params::row(text(row, at_row)?, at_row)?;
        Ok(Wire::Map(vec![
            (Key::Id(0), over),
            (Key::Id(1), Wire::U64(0)),
            (
                Key::Id(2),
                self.body(members, "for_each", &params, at, scope)?,
            ),
        ]))
    }

    fn body(
        &self,
        members: Members<'j>,
        name: &str,
        params: &Params<'_>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let here = &at.key(name)?;
        let body: &'j Json = members.get(name).ok_or_else(|| missing(here))?;
        let scope = Scope {
            params: Some(params),
            bodies: scope.bodies + 1,
            ..*scope
        };
        self.batch_request(object(body, here)?, here, &scope)
    }
}

fn missing(at: &Place<'_>) -> NamedError {
    at.refuse("the member is missing")
}
