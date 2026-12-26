//! Repository write-admission domain (S5c-X PR6b-2a).
//!
//! One `Arc<tokio::sync::Mutex<()>>` per repository. [`RepoWriteDomain::admit`]
//! issues an opaque [`RepoWritePermit`] that carries the repository instance's
//! unique identity token; the permit is the capability every mutation
//! implementation will require.
//!
//! A holder busy with one table may lend the permit for the opening of the
//! others (`lend_for_table`).
//!
//! Lock order: this permit is acquired FIRST — before marker persistence
//! mutex, per-table DDL admission, the raise-intent → drain-writers →
//! unique-write-lock barrier sequence, and the terminal `bindings_lock` /
//! counter `persist_lock`. The leader commit path acquires NOTHING here.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use crate::meta::repo_identity::RepoIdentity;
use rand::TryRngCore;
use shamir_storage::error::{DbError, DbResult};
use shamir_wal::WalGroupCommit;

#[cfg(any(test, feature = "test-util"))]
use tokio::sync::Notify;

/// Process-global counter producing one unique token per
/// [`RepoWriteDomain`] construction. Starts at 1 (0 is never handed out).
static NEXT_REPO_WRITE_DOMAIN_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Process-global counter producing one unique token per outstanding
/// reservation (across ALL domains). Starts at 1 (0 means "no reservation").
static NEXT_REPO_WRITE_RESERVATION_TOKEN: AtomicU64 = AtomicU64::new(1);

/// The repository write-admission domain: one per repository instance.
///
/// The `repo_token` is unique per construction — NOT the name hash — so two
/// distinct instances that happen to share a name are never confused, and a
/// permit from one repository can never be presented at another.
pub struct RepoWriteDomain {
    /// Unique per construction; stamps every permit this domain issues.
    repo_token: u64,
    repo_name: String,
    /// Shared mutex, held as an `Arc` so admission can hand out owned
    /// guards (`lock_owned` takes `Arc<Self>`; `tokio::sync::Mutex` itself
    /// is not `Clone`).
    mutex: Arc<tokio::sync::Mutex<()>>,
    /// Set while the holder of `mutex` works on one table only.
    loan: arc_swap::ArcSwapOption<Loan>,
    loan_opened: tokio::sync::Notify,
    /// One borrowed open at a time.
    borrowers: Arc<tokio::sync::Mutex<()>>,
    /// Outstanding-reservation hook (S5c-X PR6b-2c): while non-zero, ordinary
    /// [`RepoWriteDomain::admit`] is rejected; only
    /// [`RepoWriteDomain::admit_for_close`], the reservation token holder via
    /// [`RepoWriteDomain::admit_with_reservation`], and already-held permits
    /// proceed. 0 = no reservation.
    reserved_token: AtomicU64,
    dictionary_incarnation: arc_swap::ArcSwapOption<DictionaryIncarnation>,
    /// Signalled when this instance stops being the one under its name; the
    /// value says whether another instance took the name.
    replaced: tokio::sync::watch::Sender<bool>,
    /// Signalled when a table leaves its name in this instance.
    tables_removed: tokio::sync::watch::Sender<()>,
    /// Stamp a stored table count must carry to be trusted. Unset: a domain
    /// outside a repository open, which trusts whatever is stored.
    count_epoch: OnceLock<[u8; 16]>,
    /// The repository's WAL, for table work that writes index postings from
    /// rows outside a commit.
    wal: OnceLock<Arc<WalGroupCommit>>,
    /// Set once recovery replayed everything: an empty table may then be
    /// taken to count zero.
    count_probe: AtomicBool,
    #[cfg(any(test, feature = "test-util"))]
    contended_admission: arc_swap::ArcSwapOption<Notify>,
}

struct Loan {
    table: String,
    guard: Weak<tokio::sync::OwnedMutexGuard<()>>,
}

/// While alive, other tables of the repository may be opened under the
/// lender's admission, see [`RepoWriteDomain::admit_for_open`].
pub struct TableLoan {
    domain: Arc<RepoWriteDomain>,
}

impl Drop for TableLoan {
    fn drop(&mut self) {
        self.domain.loan.store(None);
    }
}

struct DictionaryIncarnation {
    identity: RepoIdentity,
    token: [u8; 16],
}

/// Opaque capability issued by [`RepoWriteDomain::admit`].
///
/// Holds the domain mutex for its lifetime. `Clone` is deliberately NOT
/// derived: a permit is a unique capability, not a shareable handle.
///
/// A permit cannot be forged: it has no public constructor and is not `Clone`.
///
/// ```compile_fail
/// use shamir_engine::repo::RepoWritePermit;
/// let forged = RepoWritePermit { domain_token: 1, guard: unimplemented!() };
/// ```
pub struct RepoWritePermit {
    domain_token: u64,
    /// Shared with borrowed permits: the domain is free once all are gone.
    guard: Arc<tokio::sync::OwnedMutexGuard<()>>,
    _borrower: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl RepoWritePermit {
    pub fn domain_token(&self) -> u64 {
        self.domain_token
    }
}

/// Errors raised by the write-admission domain.
#[derive(Debug, thiserror::Error)]
pub enum RepoWriteError {
    #[error(
        "repository '{repo}' has an outstanding write reservation; ordinary mutations are rejected"
    )]
    Reserved { repo: String },
    #[error("repository '{repo}' cannot be admitted against itself (acquired once or rejected)")]
    SameRepository { repo: String },
}

/// RAII handle for an outstanding write reservation: while alive, ordinary
/// [`RepoWriteDomain::admit`] calls are rejected. The holder is identified
/// by this unforgeable reference; the reservation clears its own slot on drop.
// S5c-X PR6b-2b/2c: lifecycle owner / paused-receipt reservation.
#[cfg_attr(not(test), allow(dead_code))]
pub struct RepoWriteReservation {
    domain: Arc<RepoWriteDomain>,
    token: u64,
}

impl RepoWriteReservation {
    /// The unique reservation token (diagnostic only; admission requires the
    /// opaque reservation reference).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn token(&self) -> u64 {
        self.token
    }
}

impl Drop for RepoWriteReservation {
    fn drop(&mut self) {
        let _ = self.domain.reserved_token.compare_exchange(
            self.token,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

impl RepoWriteDomain {
    /// Allocate a new domain with the next process-unique token.
    pub fn new(repo_name: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            repo_token: NEXT_REPO_WRITE_DOMAIN_TOKEN.fetch_add(1, Ordering::Relaxed),
            repo_name: repo_name.into(),
            mutex: Arc::new(tokio::sync::Mutex::new(())),
            loan: arc_swap::ArcSwapOption::empty(),
            loan_opened: tokio::sync::Notify::new(),
            borrowers: Arc::new(tokio::sync::Mutex::new(())),
            reserved_token: AtomicU64::new(0),
            dictionary_incarnation: arc_swap::ArcSwapOption::empty(),
            replaced: tokio::sync::watch::Sender::new(false),
            tables_removed: tokio::sync::watch::Sender::new(()),
            count_epoch: OnceLock::new(),
            wal: OnceLock::new(),
            count_probe: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-util"))]
            contended_admission: arc_swap::ArcSwapOption::empty(),
        })
    }

    fn permit(&self, guard: tokio::sync::OwnedMutexGuard<()>) -> RepoWritePermit {
        RepoWritePermit {
            domain_token: self.repo_token,
            guard: Arc::new(guard),
            _borrower: None,
        }
    }

    /// The holder of `permit` declares that until the loan is dropped it
    /// works on `table` alone. `None` while another loan is out.
    pub fn lend_for_table(
        self: &Arc<Self>,
        permit: &RepoWritePermit,
        table: &str,
    ) -> Option<TableLoan> {
        self.debug_check_permit(permit);
        let loan = Arc::new(Loan {
            table: table.to_owned(),
            guard: Arc::downgrade(&permit.guard),
        });
        let previous = self.loan.compare_and_swap(&None::<Arc<Loan>>, Some(loan));
        if previous.is_some() {
            return None;
        }
        self.loan_opened.notify_waiters();
        Some(TableLoan {
            domain: Arc::clone(self),
        })
    }

    /// Admission to open `table`: the domain itself, or a share of a holder
    /// that lent it for another table, so that a long build of one table does
    /// not keep the others from being opened.
    pub async fn admit_for_open(
        self: &Arc<Self>,
        table: &str,
    ) -> Result<RepoWritePermit, RepoWriteError> {
        tokio::select! {
            biased;
            permit = self.borrow(table) => Ok(permit),
            permit = self.admit() => permit,
        }
    }

    async fn borrow(&self, table: &str) -> RepoWritePermit {
        loop {
            let mut opened = std::pin::pin!(self.loan_opened.notified());
            opened.as_mut().enable();
            let loan = self.loan.load_full().filter(|loan| loan.table != table);
            if let Some(loan) = loan {
                let borrower = Arc::clone(&self.borrowers).lock_owned().await;
                let current = self.loan.load_full();
                let still_lent = current.is_some_and(|current| Arc::ptr_eq(&current, &loan));
                if still_lent && !self.has_outstanding_reservation() {
                    if let Some(guard) = loan.guard.upgrade() {
                        return RepoWritePermit {
                            domain_token: self.repo_token,
                            guard,
                            _borrower: Some(borrower),
                        };
                    }
                }
            }
            opened.await;
        }
    }

    /// Set the stamp of this open; the first one stays.
    pub fn set_count_epoch(&self, epoch: [u8; 16]) {
        let _ = self.count_epoch.set(epoch);
    }

    pub fn count_epoch(&self) -> Option<[u8; 16]> {
        self.count_epoch.get().copied()
    }

    /// Set the WAL; the first one stays.
    pub fn set_wal(&self, wal: &Arc<WalGroupCommit>) {
        self.wal.get_or_init(|| Arc::clone(wal));
    }

    /// Make every commit visible by now survive a power cut. Postings built
    /// from rows, and the removal of an index, must not be stored before.
    pub async fn sync_wal(&self) -> DbResult<()> {
        let Some(wal) = self.wal.get() else {
            return Ok(());
        };
        if !wal.is_durable(wal.durability_mark()) {
            wal.sync_now().await?;
        }
        Ok(())
    }

    pub fn allow_count_probe(&self) {
        self.count_probe.store(true, Ordering::Release);
    }

    pub fn count_probe_allowed(&self) -> bool {
        self.count_probe.load(Ordering::Acquire)
    }

    /// Admission only if nobody holds or has reserved the domain.
    pub fn try_admit(self: &Arc<Self>) -> Option<RepoWritePermit> {
        let permit = self.try_admit_for_close()?;
        (self.reserved_token.load(Ordering::Acquire) == 0).then_some(permit)
    }

    /// [`admit_for_close`](Self::admit_for_close) that never waits: `None`
    /// while somebody holds the domain.
    pub fn try_admit_for_close(self: &Arc<Self>) -> Option<RepoWritePermit> {
        let guard = self.mutex.clone().try_lock_owned().ok()?;
        Some(self.permit(guard))
    }

    // Test-only seam: facade tests arm the contended-admission path.
    #[cfg(any(test, feature = "test-util"))]
    pub fn install_contended_admission_for_test(&self, notification: Arc<Notify>) {
        self.contended_admission.store(Some(notification));
    }

    /// Return this live domain's random dictionary token for the durable identity.
    /// Callers hold a write admission permit, so identity changes are serialized.
    pub fn dictionary_incarnation(&self, identity: RepoIdentity) -> DbResult<[u8; 16]> {
        if let Some(current) = self.dictionary_incarnation.load_full() {
            if current.identity == identity {
                return Ok(current.token);
            }
        }
        let mut token = [0; 16];
        rand::rngs::OsRng
            .try_fill_bytes(&mut token)
            .map_err(|error| {
                DbError::Storage(format!("dictionary incarnation entropy: {error}"))
            })?;
        self.dictionary_incarnation
            .store(Some(Arc::new(DictionaryIncarnation { identity, token })));
        Ok(token)
    }

    /// The live dictionary token, from memory. `None`: no caller can hold a
    /// valid token for this instance.
    pub fn current_dictionary_incarnation(&self) -> Option<[u8; 16]> {
        let current = self.dictionary_incarnation.load();
        current.as_ref().map(|current| current.token)
    }

    /// Retire the token after the durable repository identity changed.
    pub fn forget_dictionary_incarnation(&self) {
        self.dictionary_incarnation.store(None);
    }

    /// The registry put another instance under this name.
    pub fn announce_replaced(&self) {
        self.replaced.send_replace(true);
    }

    /// The registry dropped or renamed this instance: the name leads nowhere.
    pub fn announce_removed(&self) {
        self.replaced.send_replace(false);
    }

    /// Changes once the instance is announced as removed (`false`) or replaced
    /// (`true`).
    pub fn replacement_watch(&self) -> tokio::sync::watch::Receiver<bool> {
        self.replaced.subscribe()
    }

    /// A table was dropped or renamed away; the catalogue no longer has it.
    pub fn announce_table_removed(&self) {
        self.tables_removed.send_replace(());
    }

    /// Changes each time a table is announced as removed.
    pub fn table_removal_watch(&self) -> tokio::sync::watch::Receiver<()> {
        self.tables_removed.subscribe()
    }

    /// Admit an ordinary repository write.
    ///
    ///
    /// The reservation is checked AFTER acquiring the mutex (a reservation
    /// placed between a pre-lock check and the lock must win, so the single
    /// authoritative check happens inside; rejection is performed by dropping
    /// the guard and returning the error).
    pub async fn admit(self: &Arc<Self>) -> Result<RepoWritePermit, RepoWriteError> {
        #[cfg(not(any(test, feature = "test-util")))]
        let guard = self.mutex.clone().lock_owned().await;

        #[cfg(any(test, feature = "test-util"))]
        let guard = {
            let mut lock = std::pin::pin!(self.mutex.clone().lock_owned());
            futures::future::poll_fn(|cx| {
                let result = std::future::Future::poll(lock.as_mut(), cx);
                if result.is_pending() {
                    if let Some(notification) = self.contended_admission.load_full() {
                        notification.notify_one();
                    }
                }
                result
            })
            .await
        };
        if self.reserved_token.load(Ordering::Acquire) != 0 {
            return Err(RepoWriteError::Reserved {
                repo: self.repo_name.clone(),
            });
        }
        Ok(self.permit(guard))
    }

    /// Admit a repository-close write. Ignores the reservation — repository
    /// close must always be admitted.
    // S5c-X PR6b-2b/2c: lifecycle owner (no caller until then).
    #[allow(dead_code)]
    // Cross-crate seam: facade receipt tests drive the close admission.
    pub async fn admit_for_close(self: &Arc<Self>) -> RepoWritePermit {
        let guard = self.mutex.clone().lock_owned().await;
        self.permit(guard)
    }

    /// Rejects reservations from another domain, stale references and empty
    /// slots after acquiring the domain mutex.
    pub async fn admit_with_reservation(
        self: &Arc<Self>,
        reservation: &RepoWriteReservation,
    ) -> Result<RepoWritePermit, RepoWriteError> {
        let guard = self.mutex.clone().lock_owned().await;
        if reservation.token == 0
            || !Arc::ptr_eq(self, &reservation.domain)
            || self.reserved_token.load(Ordering::Acquire) != reservation.token
        {
            return Err(RepoWriteError::Reserved {
                repo: self.repo_name.clone(),
            });
        }
        Ok(self.permit(guard))
    }

    /// Place the single outstanding write reservation.
    ///
    /// Returns Some only if no reservation is outstanding; token zero is
    /// reserved for the empty slot and can never authorize admission.
    pub fn try_place_reservation(self: &Arc<Self>) -> Option<RepoWriteReservation> {
        let token = NEXT_REPO_WRITE_RESERVATION_TOKEN.fetch_add(1, Ordering::Relaxed);
        if token == 0 {
            return None;
        }
        self.reserved_token
            .compare_exchange(0, token, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| RepoWriteReservation {
                domain: Arc::clone(self),
                token,
            })
    }

    // S5c-X PR6b-2b/2c: lifecycle owner / paused-receipt reservation.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn has_outstanding_reservation(&self) -> bool {
        self.reserved_token.load(Ordering::Acquire) != 0
    }

    /// Identity check required by the design: the presented permit must have
    /// been issued by THIS exact repository instance — checked against the
    /// instance's unique token, not by name and not by `try_lock`.
    pub fn debug_check_permit(&self, permit: &RepoWritePermit) {
        debug_assert_eq!(
            permit.domain_token(),
            self.repo_token,
            "permit was issued by a different RepoWriteDomain instance (repo '{}')",
            self.repo_name
        );
    }

    /// Instance-unique token accessor (dual-admission ordering).
    // Cross-crate seam: facade write-domain tests assert permit/domain tokens.
    pub fn token(&self) -> u64 {
        self.repo_token
    }

    pub fn repo_name(&self) -> &str {
        &self.repo_name
    }

    /// Admit a PAIR of repositories for a cross-repository mutation (e.g.
    /// an online migration touching source and destination). Both domains'
    /// mutexes are acquired in ASCENDING unique-token order, so any two
    /// callers admitting the same pair in either argument order (migration
    /// A→B vs B→A) acquire in an identical global order — no deadlock.
    /// Equal identities are REJECTED, not collapsed: the design is
    /// "acquired once or rejected" — a migration source and destination
    /// that resolve to the same repository instance is a caller bug.
    pub async fn admit_pair(
        a: &Arc<Self>,
        b: &Arc<Self>,
    ) -> Result<(RepoWritePermit, RepoWritePermit), RepoWriteError> {
        if Arc::ptr_eq(a, b) {
            return Err(RepoWriteError::SameRepository {
                repo: a.repo_name.clone(),
            });
        }
        // Ascending token order; ties are impossible (tokens are unique).
        let (first, second) = if a.token() < b.token() {
            (a, b)
        } else {
            (b, a)
        };
        let first_permit = first.admit().await?;
        let second_permit = second.admit().await?;
        // Restore the caller's (source, destination) argument order.
        if first.token() == a.token() {
            Ok((first_permit, second_permit))
        } else {
            Ok((second_permit, first_permit))
        }
    }
}
