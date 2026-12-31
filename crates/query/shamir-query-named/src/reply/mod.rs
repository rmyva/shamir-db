//! The reply half: the numeric reply of the server as the named JSON the
//! TypeScript client gives its caller. It is a port of `bridge/project-result.ts`
//! and of `name-reply.ts`, `select-slots.ts` and `service-records.ts` under
//! `dictionary/numeric`.

mod bytes;
mod ids;
mod out;
mod outcome;
mod plan;
mod walk;

pub(crate) use bytes::{member, Entries, Reader, Token};
pub(crate) use out::Writer;
pub(crate) use plan::{
    BodyPlan, CallerId, Deed, Effects, Labels, OpKind, OpPlan, RequestPlan, RootPlan,
};

pub use ids::{IdNames, Ids, RepoIds, WantedIds};
pub use outcome::{Outcome, Rendered};
pub use plan::{passes_later, NamedOperation, ReplyPlan};
pub(crate) use walk::value_id;
pub use walk::{render, wanted_ids};

#[cfg(test)]
pub(crate) use plan::{effect_lists, guarded};
#[cfg(test)]
pub(crate) use walk::named_structs;
