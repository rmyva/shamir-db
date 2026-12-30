//! The reply half: the numeric reply of the server as the named JSON the
//! TypeScript client gives its caller. It is a port of `bridge/project-result.ts`
//! and of `name-reply.ts`, `select-slots.ts` and `service-records.ts` under
//! `dictionary/numeric`.

mod bytes;
mod ids;
mod out;
mod plan;
mod walk;

pub(crate) use plan::{BodyPlan, Labels, OpKind, OpPlan, RootPlan};

pub use ids::{IdNames, Ids, RepoIds, WantedIds};
pub use plan::ReplyPlan;
pub use walk::{render, wanted_ids};

#[cfg(test)]
pub(crate) use walk::named_structs;
