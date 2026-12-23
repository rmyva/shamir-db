//! Offline commands write into the server's tamper-evident audit log: the
//! retained history is verified, one entry is chained to its tail, and both
//! trusted anchors are moved with it.

use std::io;
use std::path::Path;

use serde::Serialize;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::audit_chain::{AuditChain, AuditChainWriter, AuditError};
use shamir_db::engine::repo::SeedHold;
use zeroize::Zeroizing;

use crate::audit_appender::AuditRecoveryError;
use crate::replication_seed::{seed_holds, SeedError};
use crate::server_meta::{open_existing, MetaError, ServerMetaStore};

/// Why the server's audit log could not take an entry.
#[derive(Debug, thiserror::Error)]
pub enum AuditRecordError {
    /// The chain key or the anchor in `server_meta`.
    #[error("audit key or anchor: {0}")]
    Meta(#[from] MetaError),
    /// The retained history does not verify.
    #[error("audit history: {0}")]
    History(#[from] AuditRecoveryError),
    /// The entry was refused or not made durable.
    #[error("audit append: {0}")]
    Append(#[from] AuditError),
    /// The details did not encode.
    #[error("audit details: {0}")]
    Details(#[from] rmp_serde::encode::Error),
}

/// The server's audit log, open at its verified tail. The caller holds the
/// data-directory lock as long as this lives.
pub(crate) struct OfflineAudit {
    writer: AuditChainWriter,
    meta: ServerMetaStore,
}

impl OfflineAudit {
    /// [`Self::open`] with the metadata of `data_dir`; `None` if it has none,
    /// and so no chain key.
    pub(crate) fn open_in(data_dir: &Path) -> Result<Option<Self>, AuditRecordError> {
        let meta_dir = data_dir.join("server_meta");
        if !meta_dir.exists() {
            return Ok(None);
        }
        Self::open(data_dir, open_existing(meta_dir)?).map(Some)
    }

    pub(crate) fn open(data_dir: &Path, meta: ServerMetaStore) -> Result<Self, AuditRecordError> {
        let key = Zeroizing::new(meta.audit_chain_key()?);
        let (appender, (next_seq, prev_hmac)) = meta.open_audit_recovered_strict(data_dir, &key)?;
        let chain = AuditChain::from_checkpoint(*key, next_seq, prev_hmac);
        Ok(Self {
            writer: AuditChainWriter::new(chain, appender),
            meta,
        })
    }

    pub(crate) fn meta(&self) -> &ServerMetaStore {
        &self.meta
    }

    /// Written before the first change of an offline action on `user`: if
    /// the process dies on the way, the log still tells what was begun.
    pub(crate) fn intend(
        &self,
        event: &str,
        user: &str,
        details: &impl Serialize,
        now_ns: u64,
    ) -> Result<(), AuditRecordError> {
        self.write(event, user, "intent", details, now_ns)
    }

    /// One durable entry for a successful offline action on `user`.
    pub(crate) fn append(
        &self,
        event: &str,
        user: &str,
        details: &impl Serialize,
        now_ns: u64,
    ) -> Result<(), AuditRecordError> {
        self.write(event, user, "ok", details, now_ns)
    }

    fn write(
        &self,
        event: &str,
        user: &str,
        result: &str,
        details: &impl Serialize,
        now_ns: u64,
    ) -> Result<(), AuditRecordError> {
        let details = rmp_serde::to_vec_named(details)?;
        self.writer
            .append(event, "offline", user, "", [0; 8], result, details, now_ns)?;
        self.writer.checkpoint_now()?;
        let (next_seq, prev_hmac) = self.writer.chain().checkpoint();
        self.meta.store_audit_checkpoint(next_seq, prev_hmac)?;
        Ok(())
    }
}

#[derive(Serialize)]
struct HoldCancelDetails<'a> {
    db: &'a str,
    repo: &'a str,
    hold: &'a str,
    floor: u64,
}

/// `replication-seed-holds`: the journal holds in force in a stopped source,
/// after cancelling `release` with its audit entries.
pub async fn journal_holds(
    data_dir: &Path,
    db: &str,
    repo: &str,
    release: Option<&str>,
) -> Result<Vec<SeedHold>, SeedError> {
    let mut audit = None;
    seed_holds(data_dir, db, repo, release, |hold, done| {
        let now_ns = UnixNanos::try_now()
            .map_err(|_| SeedError::Io(io::Error::other("system clock unavailable")))?
            .as_u64();
        let details = HoldCancelDetails {
            db,
            repo,
            hold: &hold.id,
            floor: hold.floor,
        };
        let account = hold.follower.as_ref().map_or("", |f| f.user.as_str());
        record_hold_cancel(&mut audit, data_dir, account, &details, done, now_ns)
            .map_err(|error| SeedError::Io(io::Error::other(error)))
    })
    .await
}

/// The intent before a cancellation, the outcome after it (`done`).
fn record_hold_cancel(
    audit: &mut Option<OfflineAudit>,
    data_dir: &Path,
    account: &str,
    details: &HoldCancelDetails<'_>,
    done: bool,
    now_ns: u64,
) -> Result<(), AuditRecordError> {
    const EVENT: &str = "cancel_journal_hold";
    if done {
        if let Some(audit) = audit {
            audit.append(EVENT, account, details, now_ns)?;
        }
        return Ok(());
    }
    // Verified before anything changes: a broken history refuses.
    *audit = OfflineAudit::open_in(data_dir)?;
    match audit {
        Some(audit) => audit.intend(EVENT, account, details, now_ns)?,
        None => tracing::warn!("cancel: no server metadata, no server audit entry"),
    }
    Ok(())
}
