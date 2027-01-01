//! The result of one operation.

use shamir_types::types::value::QueryValue;

/// What one operation of a batch gave, or one page of a cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NamedResult<'r>(&'r QueryValue);

impl<'r> NamedResult<'r> {
    pub(super) fn of(result: &'r QueryValue) -> Self {
        Self(result)
    }

    /// The result of `alias` among those of a body. A leading `@` is no part of
    /// an alias.
    pub(super) fn among(results: &'r QueryValue, alias: &str) -> Option<Self> {
        let alias = alias.strip_prefix('@').unwrap_or(alias);
        results.get(alias).map(Self)
    }

    /// The records: rows of data as maps by field name or by label, or the answer
    /// of an administrative operation. `_id` is the record id.
    pub fn records(self) -> &'r [QueryValue] {
        let records = self.0.get("records").and_then(QueryValue::as_array);
        records.map_or(&[], Vec::as_slice)
    }

    /// What a function returned.
    pub fn value(self) -> Option<&'r QueryValue> {
        self.0.get("value")
    }

    /// The result of an operation of the nested batch this one ran.
    pub fn nested(self, alias: &str) -> Option<Self> {
        Self::among(self.value()?, alias)
    }

    /// The same of one turn of a loop, counted from 0.
    pub fn nested_in_turn(self, turn: usize, alias: &str) -> Option<Self> {
        Self::among(self.value()?.as_array()?.get(turn)?, alias)
    }

    /// Whether the condition `when` did not hold, so that nothing was done.
    pub fn is_skipped(self) -> bool {
        self.0.get("skipped").and_then(QueryValue::as_bool) == Some(true)
    }

    /// Any member, such as `receipt`, `pagination`, `stats` or `versions`.
    pub fn get(self, member: &str) -> Option<&'r QueryValue> {
        self.0.get(member)
    }
}
