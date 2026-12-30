//! What a `$query` can reach in the result of an operation: a port of
//! `refTargets` (`query-path.ts`).

#[cfg(test)]
use std::cell::Cell;
use std::rc::Rc;

use shamir_collections::TMap;
use shamir_query_types::batch::BatchLimits;

use crate::json::{Json, Members, Place};
use crate::lower::batch::base_name;
use crate::lower::read::ReadShape;
use crate::lower::Lowering;
use crate::request::{repository_of, MAIN};
use crate::NamedError;

#[cfg(test)]
thread_local! {
    /// Entries read as targets on this thread.
    pub(crate) static TARGET_READS: Cell<usize> = const { Cell::new(0) };
}

/// What a path has reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    /// The results of a nested body, by alias.
    Results,
    /// One such set of results per turn of a loop.
    Turns,
    Records,
    Row,
    Value,
}

/// An operation as the start of a path. Its entry may be of any size and not
/// checked yet, so it is read once, not for every reference or step.
#[derive(Debug)]
pub(in crate::lower) struct Target {
    pub(super) level: Level,
    /// The repository its field names belong to.
    pub(super) repo: String,
    /// The slots of its output columns, by label.
    pub(super) columns: TMap<String, u64>,
    /// The operations of its body with their slots, by alias.
    pub(super) nested: TMap<String, (u64, Rc<Target>)>,
}

impl Lowering<'_, '_> {
    /// The target of `entry`, known by its address: the request does not move
    /// during the walk. `at` only counts the bodies inside each other.
    pub(super) fn target(&self, entry: &Json, at: &Place<'_>) -> Result<Rc<Target>, NamedError> {
        let address = std::ptr::from_ref(entry) as usize;
        if let Some(known) = self.targets.borrow().get(&address) {
            return Ok(Rc::clone(known));
        }
        let target = Rc::new(self.read_target(entry, at)?);
        self.targets
            .borrow_mut()
            .insert(address, Rc::clone(&target));
        Ok(target)
    }

    fn read_target(&self, entry: &Json, at: &Place<'_>) -> Result<Target, NamedError> {
        #[cfg(test)]
        TARGET_READS.with(|reads| reads.set(reads.get() + 1));
        let members = entry.members().unwrap_or(Members::EMPTY);
        let batch = members.get("batch");
        let body = batch
            .or_else(|| members.get("for_each"))
            .and_then(|body| body.get("queries"))
            .and_then(Json::members);
        let mut nested = TMap::default();
        for ((alias, entry), slot) in body
            .into_iter()
            .flat_map(Members::iter)
            .take(BatchLimits::CEILING.max_queries)
            .zip(0..)
        {
            let alias = base_name(alias);
            let target = self.target(entry, &at.key(alias)?)?;
            nested.entry(alias.to_owned()).or_insert((slot, target));
        }
        let level = match (body, batch) {
            (Some(_), Some(_)) => Level::Results,
            (Some(_), None) => Level::Turns,
            (None, _) if members.get("call").is_some() => Level::Value,
            (None, _) => Level::Records,
        };
        Ok(Target {
            level,
            repo: repository_of(members).unwrap_or(MAIN).to_owned(),
            columns: ReadShape::columns_of(entry),
            nested,
        })
    }
}
