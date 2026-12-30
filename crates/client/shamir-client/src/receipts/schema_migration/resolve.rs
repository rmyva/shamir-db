//! [`Client::resolve_unknown_apply`] — the §5.3 lost-response procedure:
//! after an uncertain apply, run ONE read-only `status` for the same
//! migration id and map the outcome. The apply itself is never resent.

use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationErrorCode, SchemaMigrationTarget,
};

use crate::Client;

use super::apply::{applied_head, RELEASE_PENDING};
use super::error::MigrationError;
use super::set::ApplicationMigrationSet;
use super::status::{query_status_raw, verify_prefix, verify_reported_prefix, PrefixCoverage};

/// Opaque attempt token bound BEFORE an apply send: the database, the
/// target identity, and the exact id / ordinal / canonical checksum of the
/// body that was in flight. Produced by `apply_next` inside
/// [`MigrationError::UnknownOutcome`](super::MigrationError::UnknownOutcome)
/// and consumed by [`Client::resolve_unknown_apply`]. Fields are opaque to
/// callers; the accessors expose the bound values for diagnostics only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownApply {
    pub(super) db: String,
    pub(super) target: SchemaMigrationTarget,
    pub(super) migration_id: String,
    pub(super) ordinal: u64,
    pub(super) checksum: [u8; 32],
}

impl UnknownApply {
    /// Database the uncertain apply was sent to.
    pub fn db(&self) -> &str {
        &self.db
    }

    /// Target identity the apply named.
    pub fn target(&self) -> SchemaMigrationTarget {
        self.target
    }

    /// Migration id of the body that was in flight.
    pub fn migration_id(&self) -> &str {
        &self.migration_id
    }

    /// Ordinal of the body that was in flight.
    pub fn ordinal(&self) -> u64 {
        self.ordinal
    }

    /// Canonical checksum of the body that was in flight.
    pub fn checksum(&self) -> [u8; 32] {
        self.checksum
    }
}

/// The typed outcome of reconciling an unknown apply with one status query.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnknownApplyResolution {
    /// The journal proves the attempt's migration applied with the SAME id,
    /// ordinal and checksum as an entry ANYWHERE in the valid contiguous
    /// reported prefix (server-verified persisted checksum). Exact proof
    /// shadows state codes 60/61 only for a flight with a DIFFERENT id and a
    /// STRICTLY GREATER ordinal; other flights still undergo applied-head
    /// validation and cannot be contradicted by this verdict. With no flight
    /// and no error, report success, never resend.
    Applied {
        migration_id: String,
        ordinal: u64,
        checksum: [u8; 32],
    },
    /// The attempt's migration IS the unresolved journal head. State code 60
    /// returns `Err(InProgress)`; code 61 returns this `Ok(InDoubt)` verdict.
    /// When neither code is present, the legacy event-kind fallback classifies
    /// running (`started` / `operation_intent`) as in progress and the
    /// uncertain window (`in_doubt` / `failed`) as in doubt. An applied head
    /// with an unreleased fence is also in doubt: `apply_next` finishes that.
    /// The verdict carries the server's recorded reason and pending operation
    /// index when reported: no auto replay; reconciliation goes through the
    /// matching resume path or operator evidence.
    InDoubt {
        journal_status: String,
        fence_generation: u64,
        operation_index: Option<u32>,
        reason: Option<String>,
    },
    /// Verified absence: the full local prefix is proven against the
    /// reported journal (verified coverage, valid fence generation on the
    /// wire), with no unresolved event, the head being exactly the
    /// attempt's predecessor, and the attempt's ordinal being the next
    /// local ordinal of the SAME set the body came from — at ANY ordinal.
    /// It is safe to call `apply_next` again (the identical-body resume
    /// re-checks the persisted checksum before any effect). No send beyond
    /// the status query was made. A run the server ended at a refused step
    /// resolves so too: applying the unchanged body is refused again.
    ReadyToApply,
    /// The journal moved past the attempt WITHOUT proving it: the head has
    /// overtaken the attempt's ordinal with a DIFFERENT id or checksum, or
    /// the head cannot be proven at all. No false success is reported;
    /// reconcile out of band (status/plan, operator evidence).
    EvidenceUnavailable { journal_ordinal: u64 },
    /// An unresolved event exists for a DIFFERENT migration — the outcome
    /// of THIS attempt cannot be proven from the journal.
    UnmatchedUnresolved { journal_ordinal: u64 },
}

impl Client {
    /// Reconcile an uncertain apply with one read-only `status` query for
    /// the same migration id (design §5.3). Never resends the apply; on a
    /// successful [`UnknownApplyResolution::ReadyToApply`] the caller may
    /// call `apply_next` again with the SAME set — the identical-body
    /// resume path of the server.
    ///
    /// The attempt is first validated against `set` (id, ordinal and
    /// checksum must match exactly), so every verdict below is bound to the
    /// identical body the token was created for. A matching flight uses
    /// state code 60/61 first (`Err(InProgress)` / `Ok(InDoubt)`), then the
    /// legacy event-kind fallback. Exact prefix proof shadows either state
    /// code only for a DIFFERENT flight with a STRICTLY GREATER ordinal;
    /// every other applied flight remains subject to `applied_head` shape
    /// validation.
    pub async fn resolve_unknown_apply(
        &self,
        attempt: &UnknownApply,
        set: &ApplicationMigrationSet,
    ) -> Result<UnknownApplyResolution, MigrationError> {
        match set.at_ordinal(attempt.ordinal) {
            Some((body, checksum))
                if body.metadata.id == attempt.migration_id && checksum == attempt.checksum => {}
            _ => {
                return Err(MigrationError::AttemptDoesNotMatchSet {
                    migration_id: attempt.migration_id.clone(),
                    ordinal: attempt.ordinal,
                });
            }
        }
        let decoded = query_status_raw(self, &attempt.db, attempt.target).await?;
        // Journal content is only trusted when the server answered for the
        // requested identity; a mismatched echo is the typed identity
        // error, never evidence.
        if decoded.raw.target != attempt.target {
            return Err(MigrationError::from_result_code(
                decoded
                    .raw
                    .error
                    .unwrap_or(SchemaMigrationErrorCode::SchemaMigrationIdentityMismatch),
                String::from("the status target does not match the attempt's target identity"),
            ));
        }
        // The attempt's own matching unresolved head is classified first.
        if let Some(flight) = &decoded.raw.in_flight {
            if flight.migration_id == attempt.migration_id && flight.ordinal == attempt.ordinal {
                let in_doubt = match decoded.raw.error {
                    Some(SchemaMigrationErrorCode::SchemaMigrationInProgress) => false,
                    Some(SchemaMigrationErrorCode::SchemaMigrationInDoubt) => true,
                    _ => matches!(flight.status.as_str(), "applied" | "in_doubt" | "failed"),
                };
                if !in_doubt {
                    return Err(super::apply::in_flight_error(
                        &flight.status,
                        decoded.raw.error,
                        flight.operation_index,
                        decoded.in_doubt_reason.as_deref(),
                    ));
                }
                let release_pending =
                    flight.status == "applied" && applied_head(&decoded.raw)?.is_some();
                return Ok(UnknownApplyResolution::InDoubt {
                    journal_status: flight.status.clone(),
                    fence_generation: flight.fence_generation,
                    operation_index: flight.operation_index,
                    reason: if release_pending {
                        Some(RELEASE_PENDING.to_owned())
                    } else {
                        decoded.in_doubt_reason.clone()
                    },
                });
            }
        }
        let raw = &decoded.raw;
        // The attempt's exact entry anywhere in the VALID REPORTED prefix
        // (remote-only shape/contiguity/head/checksum verification — the
        // local set may legitimately end before a later head) proves it
        // applied. It shadows lifecycle state codes only for a different
        // flight with a strictly greater ordinal; all other applied flights
        // still go through applied_head validation and cannot yield Applied.
        let attempt_in_prefix = match verify_reported_prefix(raw) {
            PrefixCoverage::Verified { .. } => raw.applied.iter().any(|entry| {
                entry.ordinal == attempt.ordinal
                    && entry.id == attempt.migration_id
                    && entry.checksum == attempt.checksum
            }),
            _ => false,
        };
        let later_foreign_flight = raw.in_flight.as_ref().is_some_and(|flight| {
            flight.migration_id != attempt.migration_id && flight.ordinal > attempt.ordinal
        });
        // Exact proof bypasses applied-head validation only for a strictly
        // later flight owned by a different migration.
        if !(attempt_in_prefix && later_foreign_flight) {
            applied_head(raw)?;
        }
        // A later foreign flight's lifecycle state does not shadow exact
        // proof; all other server errors remain typed.
        if let Some(code) = raw.error {
            let shadowed = matches!(
                code,
                SchemaMigrationErrorCode::SchemaMigrationInProgress
                    | SchemaMigrationErrorCode::SchemaMigrationInDoubt
            ) && attempt_in_prefix
                && later_foreign_flight;
            if !shadowed {
                return Err(MigrationError::from_result_code(
                    code,
                    String::from(
                        "the server reported a journal error; the attempt cannot be resolved",
                    ),
                ));
            }
        }
        if attempt_in_prefix && (raw.in_flight.is_none() || later_foreign_flight) {
            return Ok(UnknownApplyResolution::Applied {
                migration_id: attempt.migration_id.clone(),
                ordinal: attempt.ordinal,
                checksum: attempt.checksum,
            });
        }
        if let Some(flight) = raw.in_flight.as_ref() {
            if matches!(
                flight.status.as_str(),
                "started" | "in_doubt" | "failed" | "operation_intent" | "operation_complete"
            ) {
                return Err(super::apply::in_flight_error(
                    &flight.status,
                    None,
                    flight.operation_index,
                    decoded.in_doubt_reason.as_deref(),
                ));
            }
            // Settled events for another migration do not prove this attempt.
            return Ok(UnknownApplyResolution::UnmatchedUnresolved {
                journal_ordinal: raw.last_applied_ordinal,
            });
        }
        // Overtaken (or the same ordinal holds a different body, or the
        // prefix cannot prove the attempt): the outcome is NOT proven — no
        // false success.
        if raw.last_applied_ordinal >= attempt.ordinal {
            return Ok(UnknownApplyResolution::EvidenceUnavailable {
                journal_ordinal: raw.last_applied_ordinal,
            });
        }
        // Verified absence requires ALL of: proven coverage (empty journal
        // or a fully verified prefix against the LOCAL set), no unresolved
        // event, the head being exactly the attempt's predecessor, and the
        // attempt's ordinal being the next local ordinal of this set. A
        // nonempty journal that reports fence generation 0 never counts as
        // ready: the next fresh apply could not fence safely. The fence
        // generation needed by the NEXT apply is the top-level durable
        // generation, guaranteed on the wire here (a legacy server with a
        // nonempty journal was already typed UnsupportedServer before this
        // runs), so readiness is ordinal-independent. Drift, a shorter set,
        // or any head/next mismatch is evidence-unavailable, never
        // ReadyToApply; nothing is resent automatically.
        let coverage = verify_prefix(set, raw);
        let head_proven = matches!(
            coverage,
            PrefixCoverage::Empty | PrefixCoverage::Verified { .. }
        );
        let fence_usable = raw.last_applied_ordinal == 0 || raw.fence_generation != 0;
        let predecessor_matches = raw.last_applied_ordinal == attempt.ordinal.saturating_sub(1);
        let next_is_attempt = set
            .next_unapplied(raw.last_applied_ordinal)
            .map(|(ordinal, _, _)| ordinal)
            == Some(attempt.ordinal);
        if head_proven && fence_usable && predecessor_matches && next_is_attempt {
            return Ok(UnknownApplyResolution::ReadyToApply);
        }
        Ok(UnknownApplyResolution::EvidenceUnavailable {
            journal_ordinal: raw.last_applied_ordinal,
        })
    }
}
