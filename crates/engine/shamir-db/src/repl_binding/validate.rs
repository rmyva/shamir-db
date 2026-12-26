//! Open-time typed validation of the subscription catalogue + the binding
//! lifecycle guards (S5c-X PR8b-2): destination DROP/RENAME, same-name
//! subscription overwrite, quarantined-subscription DROP, and the
//! destination-preserving profile mutation guards. DROP/RENAME is also
//! refused while a publication or replication profile names the target, and
//! DROP/RENAME TABLE while one names that table.

use crate::engine::table::TableManager;
use crate::query::admin::ReplStream;
use crate::repl_binding::binding::SubscriptionBinding;
use crate::repl_binding::coverage::row_is_quarantined;
use crate::repl_binding::pending::PENDING_STATE;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult, ShamirDb};
use serde::de::DeserializeOwned;
use shamir_collections::TSet;
use shamir_query_types::admin::ReplScope;
use shamir_types::codecs::basic::from_query_value;

/// One blocking subscription row, materialised while the binding guard
/// scans the catalogue so ONE typed error can name them ALL (round 5 B4).
pub(crate) struct BoundBlocker {
    pub(crate) name: String,
    pub(crate) generation: u64,
    pub(crate) quarantined: bool,
}

/// Build the typed R2/R3 refusal: names the operation, the destination and
/// every blocking subscription as `name (binding generation G, quarantined:
/// true|false)`, with the exact remedy text.
pub(crate) fn bound_error(
    operation: &str,
    db: &str,
    repo: Option<&str>,
    blockers: &[BoundBlocker],
) -> DbError {
    let mut listed = String::new();
    for blocker in blockers {
        listed.push_str(&format!(
            "\n  - {} (binding generation {}, quarantined: {})",
            blocker.name, blocker.generation, blocker.quarantined
        ));
    }
    DbError::ReplicationDestinationBound {
        detail: format!(
            "cannot {operation} destination '{db}/{}': referenced by {} subscription \
             binding(s):{listed}\nremedy: drop or reconfigure the referencing subscription(s) first",
            repo.unwrap_or("*"),
            blockers.len()
        ),
    }
}

/// Build the typed R1 refusal. Truthful remedy ONLY: an ordinary DROP of a
/// quarantined subscription is refused — the operator must re-send the drop
/// with `confirm_quarantine: true`, which releases the quarantine on the
/// durable drop (local data stays in place; seed data is NOT removed).
pub(crate) fn quarantined_error(name: &str, db: &str, repo: &str) -> DbError {
    DbError::ReplicationDestinationQuarantined {
        detail: format!(
            "subscription '{name}' is quarantined (destination '{db}/{repo}'): \
             DROP SUBSCRIPTION is refused — re-send the drop with confirm_quarantine \
             to release the quarantine (local data stays in place; seed data is \
             NOT removed)"
        ),
    }
}

/// Read every `system/subscriptions` row as an owned [`QueryValue`] — the
/// standard system-catalogue read pattern (mirrors
/// `admin_replication.rs::read_all`).
pub(crate) async fn read_subscription_rows(shamir: &ShamirDb) -> DbResult<Vec<QueryValue>> {
    let table = shamir.system_store().subscriptions_table().await?;
    read_catalogue_rows(&table, "subscriptions").await
}

/// Every row of one replication catalogue table.
async fn read_catalogue_rows(table: &TableManager, name: &str) -> DbResult<Vec<QueryValue>> {
    let refs = crate::types::common::new_map();
    let ctx = table.info_store_read_view().filter_context(&refs).await?;
    let result = table
        .read(&crate::query::read::ReadQuery::new(name), &ctx)
        .await?;
    Ok(result
        .records
        .into_iter()
        .map(|record| record.as_value().into_owned())
        .collect())
}

/// A named catalogue row's `field`, decoded. An unreadable row is an error:
/// it cannot be shown not to name the target.
fn decode_row<T: DeserializeOwned>(
    row: &QueryValue,
    kind: &str,
    field: &str,
) -> DbResult<(String, T)> {
    let name = row
        .get("name")
        .and_then(|value| value.as_str())
        .unwrap_or("<unnamed>")
        .to_string();
    let invalid = |reason: String| {
        DbError::Validation(format!(
            "{kind} '{name}' has an invalid '{field}': {reason}"
        ))
    };
    let value = row
        .get(field)
        .ok_or_else(|| invalid("missing".to_string()))?;
    let decoded = from_query_value(value).map_err(|e| invalid(e.to_string()))?;
    Ok((name, decoded))
}

/// Validate EVERY subscription row — active, paused, quarantined alike —:
/// required string fields plus a fully valid durable binding. The first
/// failure is returned as the typed
/// [`DbError::SubscriptionCatalogue`] and open aborts (the init seam calls
/// this through `refresh_resync_quarantine_cache` before returning the
/// [`ShamirDb`]).
pub async fn validate_subscription_catalogue(shamir: &ShamirDb) -> DbResult<()> {
    for row in read_subscription_rows(shamir).await? {
        let fail = |reason: String| {
            let name = row
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or("<unnamed>");
            DbError::subscription_catalogue(name, reason)
        };
        match row.get("name").and_then(|value| value.as_str()) {
            Some(name) if !name.is_empty() => {}
            _ => {
                return Err(DbError::subscription_catalogue(
                    "<unnamed>",
                    "missing or empty 'name'",
                ))
            }
        }
        for field in ["upstream", "publication"] {
            if !matches!(row.get(field), Some(QueryValue::Str(_))) {
                return Err(fail(format!("missing or non-string '{field}'")));
            }
        }
        for field in ["profile", "state"] {
            match row.get(field).and_then(|value| value.as_str()) {
                Some(value) if !value.is_empty() => {}
                _ => return Err(fail(format!("missing or empty '{field}'"))),
            }
        }
        SubscriptionBinding::from_row(&row)?;
    }
    Ok(())
}

impl ShamirDb {
    /// Is `(db, repo)` covered by a quarantine-cache key that has not been
    /// durably confirmed yet (prepublished before a persist that may still
    /// fail, retained until the next successful refresh — round 5 B2)? The
    /// cache holds BOTH confirmed and pending keys; guards treat any key
    /// exactly like a durable binding (fail closed).
    fn destination_is_pending_quarantined(&self, db: &str, repo: Option<&str>) -> bool {
        match repo {
            Some(repo) => self.resync_quarantine.reason_for(db, repo).is_some(),
            // Database-wide target: any key under `db` counts.
            None => self.resync_quarantine.snapshot().entries.contains_key(db),
        }
    }

    /// Destination binding guard: refuse when any subscription row's durable
    /// binding references `(db, repo)` (`repo: None` = any repo in `db`) OR
    /// when the quarantine cache covers the destination (a prepublished key
    /// that the failed-persist window left undurable is just as binding —
    /// round 5 B2). `operation` is the ACTUAL operation string from the
    /// caller (round 6 item 8: "DROP", "RENAME", "DROP DATABASE CASCADE",
    /// "DROP REPO CASCADE") — the refusal must never name a different
    /// operation than the one attempted. The refusal is the typed
    /// [`DbError::ReplicationDestinationBound`] naming the operation, the
    /// destination and EVERY blocking subscription with its binding
    /// generation; the blocker's `quarantined` flag covers the HIT
    /// destination's cache-pending state, not just the row marker. Runs
    /// BEFORE any live or durable mutation of the destination.
    pub(crate) async fn ensure_destinations_unbound(
        &self,
        db: &str,
        repo: Option<&str>,
        operation: &str,
    ) -> DbResult<()> {
        // Collect ALL blocking rows while scanning so one error names them
        // all (round 5 B4).
        let mut blockers: Vec<BoundBlocker> = Vec::new();
        for row in read_subscription_rows(self).await? {
            let binding = SubscriptionBinding::from_row(&row)?;
            let name = row
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or("<unnamed>")
                .to_string();
            // Round 6 item 8 / round 7 item 8: the pending-quarantine flag
            // is evaluated over EVERY matching destination of the row — a
            // FIRST-match-only check reported `quarantined: false` for a
            // healthy row whose SECOND matching destination is pending.
            let matches =
                |d: &(String, String)| d.0 == db && repo.is_none_or(|wanted| wanted == d.1);
            let hit = binding.destinations().iter().find(|d| matches(d));
            if hit.is_some() {
                let quarantined = row_is_quarantined(&row)
                    || binding.destinations().iter().any(|d| {
                        matches(d)
                            && self.destination_is_pending_quarantined(&d.0, Some(d.1.as_str()))
                    });
                blockers.push(BoundBlocker {
                    name,
                    generation: binding.generation(),
                    quarantined,
                });
            }
        }
        if !blockers.is_empty() {
            return Err(bound_error(operation, db, repo, &blockers));
        }
        // Round 5 (B2): no durable row blocks, but the quarantine cache
        // covers the destination — treat the pending key exactly like a
        // durable binding.
        if self.destination_is_pending_quarantined(db, repo) {
            return Err(DbError::ReplicationDestinationBound {
                detail: format!(
                    "cannot {operation} destination '{db}/{}': its quarantine key is \
                     prepublished (pending durable confirmation) in the replication \
                     quarantine cache; remedy: drop or reconfigure the referencing \
                     subscription(s) first",
                    repo.unwrap_or("*")
                ),
            });
        }
        self.ensure_unnamed_by_replication_config(db, repo, operation)
            .await
    }

    /// Publications and replication profiles hold databases and repositories
    /// by name, so one left behind would apply to a new one of that name. A
    /// scope covering a whole database names none of its repositories.
    async fn ensure_unnamed_by_replication_config(
        &self,
        db: &str,
        repo: Option<&str>,
        operation: &str,
    ) -> DbResult<()> {
        let holders = self
            .replication_config_naming(|scope| {
                scope.db == db && repo.is_none_or(|wanted| scope.repo.as_deref() == Some(wanted))
            })
            .await?;
        if holders.is_empty() {
            return Ok(());
        }
        Err(DbError::ReplicationDestinationBound {
            detail: format!(
                "cannot {operation} '{db}/{}': named by {}\nremedy: drop them, or recreate \
                 them without this scope, first",
                repo.unwrap_or("*"),
                holders.join(", ")
            ),
        })
    }

    /// Publications and replication profiles naming one table: dropped or
    /// renamed, they would apply to a new table of that name.
    pub(crate) async fn ensure_table_unnamed(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        operation: &str,
    ) -> DbResult<()> {
        let holders = self
            .replication_config_naming(|scope| {
                scope.db == db
                    && scope.repo.as_deref() == Some(repo)
                    && scope.table.as_deref() == Some(table)
            })
            .await?;
        if holders.is_empty() {
            return Ok(());
        }
        Err(DbError::ReplicationDestinationBound {
            detail: format!(
                "cannot {operation} '{db}/{repo}/{table}': named by {}\nremedy: drop them, or \
                 recreate them without this scope, first",
                holders.join(", ")
            ),
        })
    }

    /// `publication 'x'` and `replication profile 'y'` of every one with a
    /// scope `names` accepts.
    async fn replication_config_naming(
        &self,
        names: impl Fn(&ReplScope) -> bool,
    ) -> DbResult<Vec<String>> {
        let mut holders = Vec::new();
        let publications = self.system_store().publications_table().await?;
        for row in read_catalogue_rows(&publications, "publications").await? {
            let (name, scopes) = decode_row::<Vec<ReplScope>>(&row, "publication", "scopes")?;
            if scopes.iter().any(&names) {
                holders.push(format!("publication '{name}'"));
            }
        }
        let profiles = self.system_store().replication_profiles_table().await?;
        for row in read_catalogue_rows(&profiles, "replication_profiles").await? {
            let (name, streams) =
                decode_row::<Vec<ReplStream>>(&row, "replication profile", "streams")?;
            if streams.iter().any(|stream| names(&stream.scope)) {
                holders.push(format!("replication profile '{name}'"));
            }
        }
        Ok(holders)
    }

    /// Read the single subscription row named `name`, if any.
    pub(crate) async fn read_subscription_row(&self, name: &str) -> DbResult<Option<QueryValue>> {
        let table = self.system_store().subscriptions_table().await?;
        // Existence check on a possibly never-written catalogue: an
        // un-interned `name` spelling means no row was ever persisted —
        // absent, not a boot failure.
        if table
            .info_store_read_view()
            .interned_field_id("name")
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let existing = table
            .read(
                &crate::query::read::ReadQuery::new("subscriptions").filter(
                    crate::query::filter::Filter::Eq {
                        field: subscription_field_target(&table, "name").await?,
                        value: crate::query::filter::FilterValue::String(name.to_string()),
                    },
                ),
                &ctx,
            )
            .await?;
        Ok(existing
            .records
            .into_iter()
            .next()
            .map(|record| record.as_value().into_owned()))
    }
}

impl ShamirDb {
    /// Same-name overwrite guard: refuse CREATE SUBSCRIPTION when a row with
    /// the name already exists — a replacement binding must never silently
    /// detach quarantine coverage from data already written under the old
    /// binding. EXCEPTION (round 2 A4): a row still at
    /// `pending_durable` is an unfinished creation barrier — no follower can
    /// have started on it — so retrying the creation overwrites it (logged).
    pub(crate) async fn ensure_subscription_absent(&self, name: &str) -> DbResult<()> {
        if let Some(row) = self.read_subscription_row(name).await? {
            if row.get("state").and_then(|value| value.as_str()) == Some(PENDING_STATE) {
                log::info!(
                    "subscription '{name}' is a pending_durable creation-barrier row; \
                     overwriting it (no follower can have started on it)"
                );
                return Ok(());
            }
            return Err(DbError::Validation(format!(
                "subscription '{name}' already exists: same-name overwrite is refused \
                 (S5c-X PR8b-2); use a new name"
            )));
        }
        Ok(())
    }

    /// Subscription-DROP guard: refuse while the row is quarantined — or
    /// while its bound destination is covered by a (possibly prepublished)
    /// quarantine-cache key (round 5 B2). Dropping is not evidence that its
    /// data became consistent; the typed
    /// [`DbError::ReplicationDestinationQuarantined`] carries the truthful
    /// remedy: re-send the drop with `confirm_quarantine`.
    ///
    /// An absent row is NOT blindly idempotent: a previous failed flush may
    /// have deleted the row while its quarantine claims survive in the cache
    /// — an UNCONFIRMED retry of that state is refused exactly like the
    /// row-present form (fail closed). A genuinely unknown name (no row AND
    /// no pending claim) stays idempotent.
    ///
    /// With `confirm_quarantine` the refusal loop is skipped and the release
    /// pair is returned:
    /// - `.0` claim keys — EVERY pending key of this subscription, shared
    ///   ones included, for the per-claim rollback;
    /// - `.1` detach targets — the engine-side repo-detach set: the row's
    ///   exact bound destinations UNIONED with the own pending keys, minus
    ///   every destination still bound by ANOTHER subscription's durable
    ///   row (no stealing), for BOTH forms (a healthy drop must still
    ///   detach an interrupted apply), even on the absent-row retry.
    ///
    /// The caller abandons `.1` repos after quiescence, before the catalogue
    /// delete.
    pub(crate) async fn ensure_drop_allowed(
        &self,
        name: &str,
        confirm_quarantine: bool,
    ) -> DbResult<(Vec<(String, String)>, Vec<(String, String)>)> {
        // All OWN pending claim keys, shared keys included — rollback scope.
        let pending = self.resync_quarantine.pending_keys_for_subscription(name);
        let Some(row) = self.read_subscription_row(name).await? else {
            if confirm_quarantine {
                // Confirmed retry over a row lost to a failed flush: detach
                // only the pending keys no other subscription still binds.
                let detach = self.exclude_other_bindings(name, pending.clone()).await?;
                return Ok((pending, detach));
            }
            if let Some((db, repo)) = pending.first() {
                return Err(quarantined_error(name, db, repo));
            }
            return Ok((Vec::new(), Vec::new()));
        };
        // Round 6 item 8: consult EVERY bound destination, not only the
        // first — a quarantined/pending SECOND destination must refuse the
        // drop just like the first (a first-only check let the refusal slip
        // whenever the healthy destination happened to be listed first).
        let destinations = SubscriptionBinding::from_row(&row)?.destinations().to_vec();
        let checked = if destinations.is_empty() {
            vec![("<unknown>".to_string(), "<unknown>".to_string())]
        } else {
            destinations.clone()
        };
        if !confirm_quarantine {
            if let Some((db, repo)) = pending.first() {
                return Err(quarantined_error(name, db, repo));
            }
            for (db, repo) in &checked {
                if row_is_quarantined(&row)
                    || self.destination_is_pending_quarantined(db, Some(repo.as_str()))
                {
                    return Err(quarantined_error(name, db, repo));
                }
            }
        }
        // Detach real destinations and own pending keys, except destinations
        // still bound by another subscription.
        let mut bound: TSet<(String, String)> = TSet::default();
        for key in destinations.iter().chain(pending.iter()) {
            bound.insert(key.clone());
        }
        let detach = self
            .exclude_other_bindings(name, bound.into_iter().collect())
            .await?;
        Ok((
            if confirm_quarantine {
                pending
            } else {
                Vec::new()
            },
            detach,
        ))
    }

    /// Finding 1: BOTH drop forms detach every last-owner target through the
    /// SAME serialized receipt-worker `Abandon` job (`RepoInstance::
    /// abandon_replication`), invoked AFTER the subscription quiesce and
    /// BEFORE the catalogue delete. Confirmed runs the full repair/detach;
    /// unconfirmed detaches only a HEALTHY follower — the job's preflight
    /// refuses ambiguous follower state (unresolved parked versions, a write
    /// reservation, an outstanding receipt) with the typed
    /// [`DbError::ReplicationDestinationQuarantined`] and the binding
    /// survives (fail closed).
    pub(crate) async fn abandon_drop_targets(
        &self,
        name: &str,
        confirm_quarantine: bool,
        targets: &[(String, String)],
    ) -> DbResult<()> {
        for (db, repo_name) in targets {
            let Some(repo) = self
                .get_db(db)
                .and_then(|database| database.get_repo(repo_name))
            else {
                continue;
            };
            // Finding 1: BOTH forms run the SAME serialized receipt-worker
            // job — admission and the authoritative ambiguity flags are
            // checked INSIDE the job. A typed quarantine refusal maps to
            // the standard unconfirmed-DROP error for this target.
            if let Err(error) = repo.abandon_replication(confirm_quarantine).await {
                return Err(match error {
                    DbError::ReplicationDestinationQuarantined { .. } => {
                        quarantined_error(name, db, repo_name)
                    }
                    other => other,
                });
            }
        }
        Ok(())
    }

    /// Remove from `keys` every destination still bound by ANOTHER
    /// subscription's durable row. Binding-parse failures are PROPAGATED
    /// (fail closed), never silently skipped. TSet keeps the membership
    /// check O(1): no O(n²) scan.
    async fn exclude_other_bindings(
        &self,
        name: &str,
        keys: Vec<(String, String)>,
    ) -> DbResult<Vec<(String, String)>> {
        let mut other_bound: TSet<(String, String)> = TSet::default();
        for row in read_subscription_rows(self).await? {
            if row.get("name").and_then(|v| v.as_str()) == Some(name) {
                continue;
            }
            for dest in SubscriptionBinding::from_row(&row)?.destinations() {
                other_bound.insert(dest.clone());
            }
        }
        Ok(keys
            .into_iter()
            .filter(|key| !other_bound.contains(key))
            .collect())
    }

    /// Profile-upsert guard: when `profile` already exists and is referenced
    /// by subscription rows, the proposed streams' Pull destination set must
    /// equal every referencing row's bound destinations. Rows not
    /// referencing the profile are unaffected.
    pub(crate) async fn ensure_profile_binding_unchanged(
        &self,
        profile: &str,
        proposed: &[ReplStream],
    ) -> DbResult<()> {
        for row in read_subscription_rows(self).await? {
            if row.get("profile").and_then(|v| v.as_str()) != Some(profile) {
                continue;
            }
            // Resolve the proposed destination set lazily: only a
            // referencing row needs it.
            let destinations = SubscriptionBinding::from_streams(profile, proposed)?;
            let bound = SubscriptionBinding::from_row(&row)?;
            if bound.destinations() != destinations.as_slice() {
                let name = row
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unnamed>");
                return Err(DbError::Validation(format!(
                    "cannot recreate replication profile '{profile}': subscription '{name}' \
                     is bound to destinations {:#?} but the proposed profile has Pull \
                     destinations {destinations:#?}",
                    bound.destinations()
                )));
            }
        }
        Ok(())
    }

    /// SetProfile guard: the proposed profile's (already resolved) Pull
    /// destination set must EXACTLY equal `row`'s durable binding.
    pub(crate) async fn ensure_set_profile_binding_unchanged(
        &self,
        row: &QueryValue,
        new_profile: &str,
        proposed_streams: &[ReplStream],
    ) -> DbResult<()> {
        let proposed = SubscriptionBinding::from_streams(new_profile, proposed_streams)?;
        let bound = SubscriptionBinding::from_row(row)?;
        // `from_streams` returns the destination Vec directly, not a binding.
        if bound.destinations() != proposed.as_slice() {
            return Err(DbError::Validation(format!(
                "cannot set profile '{new_profile}': its Pull destinations {proposed:#?} differ \
                 from the bound destinations {:#?}",
                bound.destinations()
            )));
        }
        Ok(())
    }
}

/// Interned `FieldTarget` for one subscription-catalogue field spelling
/// (FK1 §A: the numeric wire carries field ids only, never spellings).
/// Lookup-only against the table's published dictionary — the catalogue
/// field names are fixed — and never mints an id.
async fn subscription_field_target(
    table: &TableManager,
    field: &str,
) -> DbResult<shamir_query_types::read::FieldTarget> {
    let id = table
        .info_store_read_view()
        .interned_field_id(field)
        .await?
        .ok_or_else(|| {
            DbError::Internal(format!("subscription field {field:?} is not interned"))
        })?;
    let id = shamir_query_types::read::FieldId::new(id)
        .ok_or_else(|| DbError::Internal(format!("interned id for {field:?} is zero")))?;
    shamir_query_types::read::IdPath::new(vec![id])
        .map(shamir_query_types::read::FieldTarget::Source)
        .ok_or_else(|| DbError::Internal(format!("empty field path for {field:?}")))
}
