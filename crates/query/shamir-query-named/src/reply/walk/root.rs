//! The walk itself, the reply root and the two passes over it.

use std::cell::RefCell;

use super::dictionary::{Dictionary, Scope, Source};
use crate::json::Place;
use crate::reply::bytes::Reader;
use crate::reply::ids::{Ids, WantedIds};
use crate::reply::out::Writer;
use crate::reply::{OpPlan, ReplyPlan, RootPlan};
use crate::request::MAIN;
use crate::tables::{tables, Shape, Tables};
use crate::{NamedError, NamedErrorKind};

/// One walk over a reply.
pub(super) struct Walk<'w> {
    pub(super) tables: &'static Tables,
    pub(super) plan: &'w ReplyPlan,
    pub(super) names: Source<'w>,
    pub(super) out: Writer,
}

/// The field ids in the numeric reply that need a name, per repository. The
/// caller reads the names from the dictionaries and hands them to [`render`].
///
/// An id in the fault of a refusal is listed like any other; when it has no
/// name, the refusal is rendered with the id.
pub fn wanted_ids(plan: &ReplyPlan, reply: &[u8]) -> Result<WantedIds, NamedError> {
    let wanted = RefCell::default();
    let walk = Walk {
        tables: tables()?,
        plan,
        names: Source::Wanted(&wanted),
        out: Writer::silent(),
    };
    walk.reply(reply)?;
    Ok(wanted.into_inner())
}

/// The named JSON of the numeric reply, at most `max_bytes` long.
pub fn render(
    plan: &ReplyPlan,
    reply: &[u8],
    ids: &Ids,
    max_bytes: usize,
) -> Result<Vec<u8>, NamedError> {
    let walk = Walk {
        tables: tables()?,
        plan,
        names: Source::Given(ids),
        out: Writer::bounded(max_bytes),
    };
    walk.reply(reply)
}

impl<'w> Walk<'w> {
    /// Write the root: a port of `projectDbReply` (`project-result.ts`).
    fn reply(mut self, bytes: &[u8]) -> Result<Vec<u8>, NamedError> {
        let at = &Place::ROOT;
        let reader = &mut Reader::new(bytes);
        let def = self.enumeration("DbResponse")?;
        let variant = self.variant(def, reader, at)?;
        self.out.open_object(at)?;
        self.out.key("kind", at)?;
        self.out.text(variant.name, at)?;
        match (variant.name, variant.shape) {
            (_, Shape::Unit) => {}
            ("error", _) => self.refusal(reader, at)?,
            ("as_of_visibility_timeout", _) => {
                let scope = &self.root_scope();
                self.struct_members("AsOfVisibilityTimeout", reader, at, scope)?;
            }
            _ => {
                let scope = &self.root_scope();
                self.beside_tag("DbResponse", variant, reader, at, scope)?;
            }
        }
        self.out.close_object(at)?;
        reader.finish(at)?;
        Ok(self.out.into_text())
    }

    /// The rows of a cursor and of a point read stand right in the root.
    fn root_scope(&self) -> Scope<'w> {
        match self.plan.root() {
            RootPlan::Rows(op) => self.scope_of(op),
            _ => Scope {
                op: None,
                dictionary: self.dictionary(MAIN),
            },
        }
    }

    pub(super) fn scope_of(&self, op: &'w OpPlan) -> Scope<'w> {
        Scope {
            op: Some(op),
            dictionary: self.dictionary(&op.repo),
        }
    }

    pub(super) fn dictionary(&self, repo: &'w str) -> Dictionary<'w> {
        Dictionary::of(self.names, self.plan, repo)
    }

    /// The operation a result answers.
    pub(super) fn answered(
        &self,
        scope: &Scope<'w>,
        at: &Place<'_>,
    ) -> Result<&'w OpPlan, NamedError> {
        scope.op.ok_or_else(|| {
            at.refuse(match self.plan.root() {
                RootPlan::Page => {
                    "the rows of a page are named by the plan of the request that opened its cursor"
                }
                _ => "the request of this plan asks for no such result",
            })
        })
    }

    /// The tables name a type they do not describe the way the walk needs it.
    pub(super) fn contradiction(&self, name: &str) -> NamedError {
        NamedError::new(
            NamedErrorKind::Internal,
            "$",
            format!("the tables do not describe {name:?} as a reply needs it"),
        )
    }
}
