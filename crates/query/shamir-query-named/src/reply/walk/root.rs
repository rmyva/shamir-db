//! The walk itself, the reply root and the two passes over it.

use std::cell::RefCell;

use super::dictionary::{Dictionary, Scope, Source};
use super::fault::Verdict;
use crate::json::Place;
use crate::reply::bytes::Reader;
use crate::reply::ids::{Ids, WantedIds};
use crate::reply::out::Writer;
use crate::reply::{OpPlan, Rendered, ReplyPlan, RootPlan};
use crate::request::MAIN;
use crate::tables::{tables, Shape, Tables, Variant};
use crate::{NamedError, NamedErrorKind};

/// One walk over a reply.
pub(super) struct Walk<'w> {
    pub(super) tables: &'static Tables,
    pub(super) plan: &'w ReplyPlan,
    pub(super) names: Source<'w>,
    pub(super) out: Writer,
}

/// The root of a reply: which one it is, and what it says of the request.
struct Root<'b> {
    variant: &'static Variant,
    /// At the payload.
    reader: Reader<'b>,
    /// An error is only that the reply is damaged; the walk finds the place.
    verdict: Result<Verdict<'b>, NamedError>,
}

/// The field ids in the numeric reply that need a name, per repository. The
/// caller reads the names from the dictionaries and hands them to [`render`].
///
/// An id in the fault of a refusal is listed like any other; when it has no
/// name, the refusal is rendered with the id. A reply that is refused here
/// cannot be rendered either, but [`render`] still tells its outcome.
pub fn wanted_ids(plan: &ReplyPlan, reply: &[u8]) -> Result<WantedIds, NamedError> {
    let wanted = RefCell::default();
    let walk = Walk {
        tables: tables()?,
        plan,
        names: Source::Wanted(&wanted),
        out: Writer::silent(),
    };
    let root = walk.root(reply)?;
    walk.write(root)?;
    Ok(wanted.into_inner())
}

/// The named JSON of the numeric reply, at most `max_bytes` long, and what the
/// request did. The outcome is there also when the text is not.
pub fn render(plan: &ReplyPlan, reply: &[u8], ids: &Ids, max_bytes: usize) -> Rendered {
    let mut outcome = plan.effects().without_reply();
    let text = tables().and_then(|tables| {
        let walk = Walk {
            tables,
            plan,
            names: Source::Given(ids),
            out: Writer::bounded(max_bytes),
        };
        let root = walk.root(reply)?;
        if let Ok(verdict) = &root.verdict {
            outcome = verdict.outcome;
        }
        walk.write(root)
    });
    Rendered { outcome, text }
}

impl<'w> Walk<'w> {
    fn root<'b>(&self, reply: &'b [u8]) -> Result<Root<'b>, NamedError> {
        let at = &Place::ROOT;
        let mut reader = Reader::new(reply);
        let variant = self.variant(self.enumeration("DbResponse")?, &mut reader, at)?;
        // A unit has no payload to look into.
        let verdict = match variant.shape {
            Shape::Unit => Ok(Verdict::APPLIED),
            _ => self.verdict(variant.name, reader, at),
        };
        Ok(Root {
            variant,
            reader,
            verdict,
        })
    }

    /// Write the root: a port of `projectDbReply` (`project-result.ts`).
    fn write(mut self, root: Root<'_>) -> Result<Vec<u8>, NamedError> {
        let at = &Place::ROOT;
        let Root {
            variant,
            mut reader,
            verdict,
        } = root;
        let reader = &mut reader;
        let (error, damage) = match verdict {
            Ok(verdict) => (verdict.error, None),
            // There is no other way to read this one.
            Err(damage) if variant.name == "error" => return Err(damage),
            Err(damage) => (None, Some(damage)),
        };
        self.out.open_object(at)?;
        self.out.key("kind", at)?;
        if let Some((refusal, transaction)) = error {
            self.out.text("error", at)?;
            self.refusal(&refusal, at)?;
            if let Some(mut transaction) = transaction {
                let here = &at.key("transaction")?;
                self.out.key("transaction", here)?;
                let scope = &self.root_scope();
                self.record("FailedTransaction", &mut transaction, here, scope)?;
            }
            reader.skip(at)?;
        } else {
            self.out.text(variant.name, at)?;
            let scope = &self.root_scope();
            match (variant.name, variant.shape) {
                (_, Shape::Unit) => {}
                ("as_of_visibility_timeout", _) => {
                    self.struct_members("AsOfVisibilityTimeout", reader, at, scope)?;
                }
                _ => self.beside_tag("DbResponse", variant, reader, at, scope)?,
            }
        }
        self.out.close_object(at)?;
        reader.finish(at)?;
        match damage {
            Some(damage) => Err(damage),
            None => Ok(self.out.into_text()),
        }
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
