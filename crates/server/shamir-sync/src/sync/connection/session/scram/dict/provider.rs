//! Authorization-time dictionary snapshot provider seam (field-id-
//! dictionary-delivery §5; task #2333, lane 2b).
//!
//! shamir-sync owns the trait so its handshake code never depends on
//! shamir-server; the production implementation
//! (`shamir_server::db_handler::DictionarySnapshotService`) implements the
//! trait via the `DictionaryProviderBridge` in shamir-server's wiring.
//! `None` (tests, tools) sends an empty dictionaries set.

use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_db::access::Actor;

use crate::connection::session::ConnectionContext;

/// Snapshot set for `actor` bound by `frame_budget_bytes` (the provider
/// applies the complete=false split; delivery §1). ACL filtering is the
/// provider's contract: unauthorized repos are simply absent.
#[async_trait::async_trait]
pub trait DictionaryProvider: Send + Sync {
    async fn snapshots_for(
        &self,
        actor: &Actor,
        frame_budget_bytes: usize,
    ) -> Vec<RepoDictionarySnapshot>;
}

/// Resolve the dictionaries member of the auth_ok emission for the
/// handshake: provider present → snapshot set bound by the configured
/// budget; provider absent → empty set (tests, tools).
pub(crate) async fn auth_ok_dictionaries(
    ctx: &ConnectionContext,
    actor: &Actor,
) -> Vec<RepoDictionarySnapshot> {
    resolve(
        ctx.dictionary_provider.as_deref(),
        ctx.dictionary_frame_budget,
        actor,
    )
    .await
}

/// Test seam over the same resolution rule without a full
/// [`ConnectionContext`].
#[cfg(test)]
pub async fn auth_ok_dictionaries_for(
    provider: Option<&dyn DictionaryProvider>,
    frame_budget: usize,
    actor: &Actor,
) -> Vec<RepoDictionarySnapshot> {
    resolve(provider, frame_budget, actor).await
}

async fn resolve(
    provider: Option<&dyn DictionaryProvider>,
    frame_budget: usize,
    actor: &Actor,
) -> Vec<RepoDictionarySnapshot> {
    match provider {
        Some(p) => p.snapshots_for(actor, frame_budget).await,
        None => Vec::new(),
    }
}
