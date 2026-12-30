//! `ReadQuery` (`lowerReadQuery` in `field-path.ts`).

use super::ReadShape;
use crate::json::{Json, Members, Place};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{repo_of_table, Key, Wire};
use crate::NamedError;

/// Names the server attaches to the rows of a history read, but only when they
/// are registered (`historyRepos` in `session.ts`).
const HISTORY_NAMES: [&str; 2] = ["_version", "_ts"];

impl<'j> Lowering<'_, 'j> {
    pub(in crate::lower) fn read_query(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let shape = ReadShape::of(members, at)?;
        let scope = scope.in_repo(members.get("from").map(repo_of_table));
        let temporal = members
            .get("temporal")
            .and_then(|temporal| temporal.get("kind"));
        if shape.is_all() && temporal.and_then(Json::as_str) == Some("history") {
            for name in HISTORY_NAMES {
                self.names.note(scope.repo, name, scope.usage);
            }
        }
        let fields = self.fields("ReadQuery")?;
        self.refuse_unknown(fields, members, at)?;
        let mut out = Vec::with_capacity(fields.len());
        for field in fields {
            let scope = Scope {
                read: Some(&shape),
                // Grouping comes before the output: only `having` and the
                // order see its columns.
                outputs: matches!(field.name, "group_by" | "order_by"),
                ..scope
            };
            let value = self.member(field, members, at, &scope)?;
            out.extend(value.map(|value| (Key::Id(field.id), value)));
        }
        Ok(Wire::Map(out))
    }
}
