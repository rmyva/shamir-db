//! F-17 (#810) keyset_safe proof stamping, split from `admin_schema.rs` for
//! the 1000-line layout limit. One export: [`stamp_keyset_safe`].

use crate::query::admin::FieldRuleDto;
use crate::query::batch::BatchError;
use crate::shamir_db::ShamirDb;

use super::admission::err_code;

/// F-17 (#810) — Stamp the server-computed `keyset_safe` proof onto each
/// rule in `new_rules` right before persisting.
///
/// For each rule:
/// - If a rule with the **same path AND same type tag** existed in
///   `prev_rules`, preserve its previously-recorded `keyset_safe` value
///   (an unchanged rule's proof doesn't expire just because the table is
///   now non-empty — it was proven at its original bind time).
/// - Otherwise (genuinely new path, or type-changed), compute a fresh
///   `table.is_proven_empty()` check, read from the records themselves: the
///   counter is not proof.  It captures the table state at the exact moment
///   the rule is bound.
///
/// **Client-supplied `keyset_safe` is always ignored** — the server
/// overwrites it unconditionally here.
pub(super) async fn stamp_keyset_safe(
    shamir: &ShamirDb,
    permit: &shamir_engine::repo::RepoWritePermit,
    db: &str,
    repo: &str,
    table: &str,
    prev_rules: &[FieldRuleDto],
    new_rules: &mut [FieldRuleDto],
) -> Result<(), BatchError> {
    let table_handle = match shamir.get_table_admitted(db, repo, table, permit).await {
        Ok(t) => t,
        Err(_) => {
            return Err(err_code(
                "internal_error",
                format!("table '{db}/{repo}/{table}' not found for keyset_safe check"),
            ));
        }
    };
    let table_empty = table_handle
        .is_proven_empty()
        .await
        .map_err(|e| err_code("internal_error", e.to_string()))?;

    for rule in new_rules.iter_mut() {
        let preserved = prev_rules
            .iter()
            .find(|prev| prev.path == rule.path && prev.r#type == rule.r#type);
        rule.keyset_safe = match preserved {
            // Unchanged rule — preserve its prior proof.
            Some(prev) => prev.keyset_safe,
            // New or type-changed rule — fresh emptiness proof.
            None => table_empty,
        };
    }
    Ok(())
}
