//! A fault in names: the repository for its slot, field names for ids, aliases
//! and labels for slots. Where the TypeScript client keeps `path` as ids beside
//! `fields`, the names stand in `path` here, and the ids only follow, in
//! `path_ids`, where one of them has no name.

use std::borrow::Cow;

use shamir_query_types::wire::preflight::unknown_fault_label;

use super::read::Fault;
use super::words::fault_words;
use super::Refusal;
use crate::json::Place;
use crate::reply::bytes::Reader;
use crate::reply::walk::root::Walk;
use crate::reply::{OpKind, OpPlan};
use crate::NamedError;

impl<'w> Walk<'w> {
    /// The members of an `error`: the code and its meaning, what the request
    /// left, the refused fields and the fault itself.
    pub(in crate::reply::walk) fn refusal(
        &mut self,
        refusal: &Refusal,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        self.meaning(refusal, at)?;
        self.out.key("fault", at)?;
        self.fault_object(&refusal.fault, &at.key("fault")?)
    }

    /// The member `fault` of a reply that refuses with more than a fault; what
    /// it means stands beside it, as in an `error`.
    pub(in crate::reply::walk) fn fault_of_reply(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let fault = Fault::read(reader, at)?;
        let outer_scope_fence = fault.known()
            == Some(shamir_query_types::wire::WireFaultCode::DictionaryMismatch)
            && fault.repo.is_some();
        let refusal = Refusal::of(fault, self.plan.effects(), outer_scope_fence);
        self.fault_object(&refusal.fault, at)?;
        self.meaning(&refusal, at)
    }

    /// A fault inside of a reply that is no refusal itself.
    pub(in crate::reply::walk) fn fault(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let fault = Fault::read(reader, at)?;
        self.fault_object(&fault, at)
    }

    /// Only the code of a fault (`projectTransactionInfo`).
    pub(in crate::reply::walk) fn fault_label(
        &mut self,
        reader: &mut Reader<'_>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        let fault = Fault::read(reader, at)?;
        self.out.text(&label(&fault), at)
    }

    /// `code`, `message`, `outcome`, `retryable` and `details` of a refusal.
    fn meaning(&mut self, refusal: &Refusal, at: &Place<'_>) -> Result<(), NamedError> {
        let fault = &refusal.fault;
        let label = label(fault);
        self.out.key("code", at)?;
        self.out.text(&label, at)?;
        let words = match fault.known() {
            Some(code) => fault_words(code),
            None => "Unknown server fault; the request outcome is not stated",
        };
        self.out.key("message", at)?;
        match fault.numeric_limit {
            Some(limit) => self.out.text(&format!("{words} (limit {limit})"), at)?,
            None => self.out.text(words, at)?,
        }
        self.out.key("outcome", at)?;
        self.out.text(refusal.outcome.as_str(), at)?;
        self.out.key("retryable", at)?;
        self.out.boolean(refusal.retryable, at)?;
        self.refused_fields(fault, at)
    }

    /// The refused fields as `details`, if there are any.
    fn refused_fields(&mut self, fault: &Fault, at: &Place<'_>) -> Result<(), NamedError> {
        if fault.refusals().is_empty() {
            return Ok(());
        }
        self.out.key("details", at)?;
        self.out.open_array(at)?;
        for refusal in fault.refusals() {
            self.out.open_object(at)?;
            self.field_of(refusal, at)?;
            self.out.close_object(at)?;
        }
        self.out.close_array(at)
    }

    fn fault_object(&mut self, fault: &Fault, at: &Place<'_>) -> Result<(), NamedError> {
        self.out.open_object(at)?;
        self.field_of(fault, at)?;
        let ops = self.traced(fault);
        match (&fault.op_trace, &ops) {
            (None, _) => {}
            (Some(_), Some(ops)) => {
                self.out.key("op_trace", at)?;
                self.texts(ops.iter().map(|op| op.alias.as_str()), at)?;
            }
            (Some(slots), None) => self.numbers("op_slots", slots, at)?,
        }
        if let Some(slot) = fault.column {
            let read = ops.as_ref().and_then(|ops| ops.last());
            let label = read.and_then(|op| match &op.kind {
                OpKind::Read(Some(labels)) => labels.get(slot),
                _ => None,
            });
            match label {
                Some(label) => {
                    self.out.key("column", at)?;
                    self.out.text(label, at)?;
                }
                None => self.number("column_slot", Some(slot), at)?,
            }
        }
        self.number("row_index", fault.row_index, at)?;
        self.number("iteration_index", fault.iteration_index, at)?;
        self.number("grammar_member", fault.grammar_member, at)?;
        self.number("numeric_limit", fault.numeric_limit, at)?;
        if !fault.faults.is_empty() {
            self.out.key("faults", at)?;
            self.out.open_array(at)?;
            for (index, leaf) in fault.faults.iter().enumerate() {
                self.fault_object(leaf, &at.index(index)?)?;
            }
            self.out.close_array(at)?;
        }
        self.out.close_object(at)
    }

    /// `code`, `repo` and `path` of a fault.
    fn field_of(&mut self, fault: &Fault, at: &Place<'_>) -> Result<(), NamedError> {
        self.out.key("code", at)?;
        self.out.text(&label(fault), at)?;
        let plan = self.plan;
        let repo = fault.repo.and_then(|slot| plan.scope(slot));
        match repo {
            Some(repo) => {
                self.out.key("repo", at)?;
                self.out.text(repo, at)?;
            }
            None => self.number("repo_slot", fault.repo, at)?,
        }
        let Some(path) = &fault.path else {
            return Ok(());
        };
        let mut is_complete = false;
        if let Some(repo) = repo {
            let dictionary = self.dictionary(repo);
            let names: Vec<_> = path.iter().map(|id| dictionary.known(*id)).collect();
            is_complete = names.iter().all(Option::is_some);
            self.out.key("path", at)?;
            self.out.open_array(at)?;
            for name in names {
                match name {
                    Some(name) => self.out.text(name, at)?,
                    None => self.out.null(at)?,
                }
            }
            self.out.close_array(at)?;
        }
        if is_complete {
            Ok(())
        } else {
            self.numbers("path_ids", path, at)
        }
    }

    /// The operations of a trace, if the request has them all.
    fn traced(&self, fault: &Fault) -> Option<Vec<&'w OpPlan>> {
        let mut body = self.plan.body();
        let mut ops = Vec::new();
        for slot in fault.op_trace.as_ref()? {
            let op = body?.op(*slot)?;
            body = op.nested();
            ops.push(op);
        }
        Some(ops)
    }

    fn texts<'t>(
        &mut self,
        texts: impl Iterator<Item = &'t str>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        self.out.open_array(at)?;
        for text in texts {
            self.out.text(text, at)?;
        }
        self.out.close_array(at)
    }

    fn numbers(&mut self, name: &str, numbers: &[u64], at: &Place<'_>) -> Result<(), NamedError> {
        self.out.key(name, at)?;
        self.out.open_array(at)?;
        for number in numbers {
            self.out.unsigned(*number, at)?;
        }
        self.out.close_array(at)
    }

    fn number(
        &mut self,
        name: &str,
        number: Option<u64>,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        match number {
            None => Ok(()),
            Some(number) => {
                self.out.key(name, at)?;
                self.out.unsigned(number, at)
            }
        }
    }
}

/// The word of a code, as every client spells it.
fn label(fault: &Fault) -> Cow<'static, str> {
    match fault.known() {
        Some(code) => Cow::Borrowed(code.label()),
        None => Cow::Owned(unknown_fault_label(fault.code)),
    }
}
