//! `BatchOp`: which operation an entry names, and its payload.

use crate::json::{clip, Json, Members, Place};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{NameUse, Wire, MAIN};
use crate::tables::{EnumDef, Ty, Variant};
use crate::NamedError;

/// Operations that write no record and no schema: a name nobody has written
/// stays unknown there (`READ_FIELD_OPS` in `numeric/session.ts`). Those with a
/// body are here because the operations inside are judged each by itself.
const READS: [&str; 27] = [
    "from",
    "list",
    "access_tree",
    "describe_function",
    "export_function",
    "check_function",
    "describe_table",
    "describe_repo",
    "get_table_schema",
    "get_buffer_config",
    "list_validators",
    "changes_since",
    "list_activity",
    "list_shape_stats",
    "read_log",
    "read_audit",
    "server_metrics",
    "backup_status",
    "export_status",
    "list_publications",
    "list_subscriptions",
    "replication_status",
    "list_journal_holds",
    "interner_dump",
    "subscribe",
    "batch",
    "for_each",
];

impl<'j> Lowering<'_, 'j> {
    pub(super) fn operation(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let variant = named_operation(self.enumeration("BatchOp")?, members, at)?;
        let reads = !scope.subscription && READS.contains(&variant.name);
        let usage = if reads { NameUse::Read } else { NameUse::Write };
        let scope = &Scope { usage, ..*scope };
        let field = variant
            .fields
            .first()
            .ok_or_else(|| self.contradiction(variant.name))?;
        let payload = match field.ty {
            Ty::Named(name) if self.tables.has_members(name) => {
                let members = if self.tables.declares(name, variant.name) {
                    members
                } else {
                    // The member only names the operation.
                    if members.get(variant.name) != Some(&Json::Bool(true)) {
                        return Err(at.key(variant.name)?.refuse("expected true"));
                    }
                    members.without_tag(variant.name)
                };
                self.flattened(name, members, at, scope)?
            }
            // A bare handle: the member that names the operation holds it.
            _ => {
                self.refuse_unknown(&[], members.without_tag(variant.name), at)?;
                let here = &at.key(variant.name)?;
                let handle = members
                    .get(variant.name)
                    .ok_or_else(|| here.refuse("the member is missing"))?;
                self.value(&field.ty, handle, here, scope)?
            }
        };
        Ok(Wire::variant(variant.id, payload))
    }

    /// `"table"`, or `["repo", "table"]`.
    pub(in crate::lower) fn table_ref(
        &self,
        json: &'j Json,
        at: &Place<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let table = match json {
            Json::Str(table) => table,
            Json::Array(pair) => match pair.as_slice() {
                [Json::Str(repo), Json::Str(table)] if repo == MAIN => table,
                [Json::Str(repo), Json::Str(table)] => {
                    return Ok(Wire::Array(vec![Wire::Str(repo), Wire::Str(table)]));
                }
                _ => return Err(at.refuse("a table outside `main` is written [repo, table]")),
            },
            other => {
                return Err(at.refuse(format!(
                    "expected the name of a table or [repo, table], found {}",
                    other.kind()
                )));
            }
        };
        Ok(Wire::Str(table))
    }
}

/// The name of the operation of an entry.
pub(super) fn operation_name(
    def: &'static EnumDef,
    members: Members<'_>,
    at: &Place<'_>,
) -> Result<&'static str, NamedError> {
    Ok(named_operation(def, members, at)?.name)
}

/// The one operation an entry names; `update` has a member `set`
/// (`resolveBatchVariant`).
fn named_operation(
    def: &'static EnumDef,
    members: Members<'_>,
    at: &Place<'_>,
) -> Result<&'static Variant, NamedError> {
    let mut found: Option<&'static Variant> = None;
    for (name, _) in members.iter() {
        let Some(variant) = def.variant(name) else {
            continue;
        };
        found = match found.map(|earlier| (earlier, earlier.name, name)) {
            None => Some(variant),
            Some((earlier, "update", "set")) => Some(earlier),
            Some((_, "set", "update")) => Some(variant),
            Some((_, earlier, _)) => {
                return Err(at.refuse(format!(
                    "the entry names two operations, {earlier:?} and {name:?}"
                )));
            }
        };
    }
    found.ok_or_else(|| match members.iter().next() {
        Some((name, _)) => at.refuse(format!(
            "the entry names no operation; {:?} is not one",
            clip(name)
        )),
        None => at.refuse("the entry names no operation"),
    })
}
