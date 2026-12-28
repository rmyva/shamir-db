use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_REGISTRATION_NAMES_PER_REQUEST: usize = 256;
pub const MAX_REGISTRATION_NAME_BYTES: usize = 256;
pub const MAX_REPO_REGISTRATION_NAMES: u64 = 1_000_000;
pub const MAX_REPO_REGISTRATION_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum InternerQuotaKind {
    Names,
    Bytes,
}
/// Interner admission limits for one repository.
///
/// `#[non_exhaustive]`: future quota knobs must not break downstream struct
/// literals. Construct with [`InternerQuota::new`]; read the public fields
/// directly.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct InternerQuota {
    pub max_names: u64,
    pub max_bytes: u64,
}

impl InternerQuota {
    /// Creates a quota admitting at most `max_names` names totalling at
    /// most `max_bytes` estimated bytes.
    pub const fn new(max_names: u64, max_bytes: u64) -> Self {
        Self {
            max_names,
            max_bytes,
        }
    }
}

/// Interner bookkeeping failures.
///
/// `#[non_exhaustive]`: new rejection reasons are added over time, so
/// downstream `match`es must carry a wildcard arm that treats an unknown
/// variant as an error, never as success.
#[derive(Debug, thiserror::Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum InternerError {
    #[error(
        "interner quota exceeded for {label}: {kind:?} limit {limit} — raise SHAMIR_INTERNER_MAX_NAMES / SHAMIR_INTERNER_MAX_NAME_BYTES (per repository) or SHAMIR_INTERNER_PROCESS_MAX_NAMES / SHAMIR_INTERNER_PROCESS_MAX_NAME_BYTES (process-wide)"
    )]
    QuotaExceeded {
        label: String,
        kind: InternerQuotaKind,
        limit: u64,
    },
    #[error("interner id collision at {id}")]
    IdCollision { id: u64 },
    #[error("interner name {name:?} is already assigned to id {existing}, not {requested}")]
    NameConflict {
        name: String,
        existing: u64,
        requested: u64,
    },
    #[error("interner id {id} is already assigned to {existing:?}, not {requested:?}")]
    IdConflict {
        id: u64,
        existing: String,
        requested: String,
    },
    #[error("interner id 0 is reserved")]
    ReservedId,
    #[error("interner id {id} was not issued")]
    IdNotIssued { id: u64 },
    #[error("interner field name is invalid")]
    InvalidName,
    #[error("interner field name is reserved")]
    ReservedName,
}

/// Internal, label-free rejection from `QuotaCounters::reserve` — the
/// public [`InternerError::QuotaExceeded`] (with the repo label) is
/// constructed at the `Interner` call sites so the hot path never clones
/// the label.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct QuotaRejection {
    pub(crate) kind: InternerQuotaKind,
    pub(crate) limit: u64,
}

#[derive(Debug)]
pub(crate) struct QuotaCounters {
    names: AtomicU64,
    bytes: AtomicU64,
}

impl QuotaCounters {
    pub(crate) fn new(names: u64, bytes: u64) -> Self {
        Self {
            names: AtomicU64::new(names),
            bytes: AtomicU64::new(bytes),
        }
    }

    pub(crate) fn snapshot(&self) -> (u64, u64) {
        (
            self.names.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn reserve(&self, quota: InternerQuota, bytes: u64) -> Result<(), QuotaRejection> {
        reserve_one(&self.names, quota.max_names, 1, InternerQuotaKind::Names)?;
        if let Err(error) = reserve_one(
            &self.bytes,
            quota.max_bytes,
            bytes,
            InternerQuotaKind::Bytes,
        ) {
            self.names.fetch_sub(1, Ordering::Relaxed);
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn refund(&self, bytes: u64) {
        self.names.fetch_sub(1, Ordering::Relaxed);
        self.bytes.fetch_sub(bytes, Ordering::Relaxed);
    }

    pub(crate) fn count_unmetered(&self, bytes: u64) {
        self.names.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }
}

fn reserve_one(
    counter: &AtomicU64,
    limit: u64,
    amount: u64,
    kind: InternerQuotaKind,
) -> Result<(), QuotaRejection> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current
            .checked_add(amount)
            .ok_or(QuotaRejection { kind, limit })?;
        if next > limit {
            return Err(QuotaRejection { kind, limit });
        }
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(()),
            Err(observed) => current = observed,
        }
    }
}
