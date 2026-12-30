//! One session family per key: opened by the first request, used by the later
//! ones, ended like the session of any other client.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use scc::hash_index::Entry;
use scc::HashIndex;
use shamir_collections::THasher;
use shamir_connect::common::credential::{HolderVerifier, UserPublicKey};
use shamir_connect::common::handle::{SessionHandle, SessionIdentity};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::frames::session::listener_profile_name;
use shamir_connect::server::dispatch::RequestHandler as _;
use shamir_connect::server::family::error::FamilyError;
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::session::MAX_SESSIONS_PER_USER;
use shamir_connect::server::{Admission, Session, SessionPermissions};
use shamir_server_security::background::JobKind;

use super::super::listener::JackServices;
use super::super::observe::{audit_session_opened, show_sessions};
use super::{AdmittedRequest, KeyHolder};

/// The session a key has now.
pub(super) struct KeySession {
    holder: [u8; 16],
    kid: String,
    credential_epoch: u64,
    identity: SessionIdentity,
    /// Never leaves the server, so no other connection can take the family over.
    handle: SessionHandle,
    last_used_ns: AtomicU64,
}

impl KeySession {
    pub(super) fn kid(&self) -> &str {
        &self.kid
    }

    pub(super) fn identity(&self) -> &SessionIdentity {
        &self.identity
    }

    pub(super) fn used_now(&self) {
        if let Ok(now) = UnixNanos::try_now() {
            self.last_used_ns.fetch_max(now.0, Ordering::Relaxed);
        }
    }

    /// Whether the session was opened for exactly this account, key and epoch.
    fn belongs_to(&self, holder: &KeyHolder) -> bool {
        self.holder == holder.user_id
            && self.kid == holder.kid
            && self.credential_epoch == holder.credential_epoch
    }
}

/// Why a verified key got no place in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine::server::jack) enum SessionRefusal {
    /// The account or the key was revoked while the session was opened.
    NotAdmitted,
    /// All sessions of the account, or of the server, are in use.
    SessionLimit,
    /// The session runs as many requests as it may.
    TooManyRequests,
    /// The session used up its request rate.
    RateLimited,
    /// No clock or no random numbers.
    Unavailable,
}

/// What a request finds at the session it wants to use.
enum Entrance {
    Admitted(AdmittedRequest),
    Ended,
    Refused(SessionRefusal),
}

/// The sessions of one listener, by mcp-jack key id. Only ids of enrolled keys
/// get in, after their signature was checked; [`Self::sweep`] forgets those
/// whose session is over.
pub(in crate::engine::server::jack) struct KeySessions {
    services: JackServices,
    /// `jack:<audience>`, never the audience of the stream listeners.
    audience: String,
    idle_limit_ns: u64,
    by_key: HashIndex<String, Arc<KeySession>, THasher>,
    open: AtomicUsize,
}

impl KeySessions {
    pub(in crate::engine::server::jack) fn new(
        services: JackServices,
        audience: &str,
        idle_limit_ns: u64,
    ) -> Self {
        Self {
            services,
            audience: format!("jack:{audience}"),
            idle_limit_ns,
            by_key: HashIndex::with_hasher(THasher::default()),
            open: AtomicUsize::new(0),
        }
    }

    /// Admit one request of `key_id` to the session of the key, opening one
    /// when there is none.
    pub(in crate::engine::server::jack) fn admit(
        &self,
        key_id: &str,
        holder: &KeyHolder,
    ) -> Result<AdmittedRequest, SessionRefusal> {
        let now_ns = UnixNanos::try_now()
            .map_err(|_| SessionRefusal::Unavailable)?
            .as_u64();
        // A session that ended since the last request is replaced, once.
        for _ in 0..2 {
            let entry = self.current_or_open(key_id, holder, now_ns)?;
            match self.enter(&entry, holder, now_ns) {
                Entrance::Admitted(admitted) => return Ok(admitted),
                Entrance::Refused(refusal) => return Err(refusal),
                Entrance::Ended => self.end(key_id, &entry),
            }
        }
        Err(SessionRefusal::NotAdmitted)
    }

    fn enter(&self, entry: &Arc<KeySession>, holder: &KeyHolder, now_ns: u64) -> Entrance {
        let JackServices {
            families,
            sessions,
            user_dir,
            ..
        } = &self.services;
        if !entry.belongs_to(holder) || self.is_idle(entry, now_ns) {
            return Entrance::Ended;
        }
        let permit = match families.admit(&entry.handle, now_ns) {
            Ok(permit) => permit,
            Err(FamilyError::AdmissionLimitReached) => {
                return Entrance::Refused(SessionRefusal::TooManyRequests)
            }
            Err(_) => return Entrance::Ended,
        };
        // The same check as before each request of a stream connection.
        if user_dir.session_admission(permit.snapshot()).is_none() {
            return Entrance::Ended;
        }
        let Some(session) = sessions.lookup_at(entry.identity.as_bytes(), now_ns) else {
            return Entrance::Ended;
        };
        entry.last_used_ns.fetch_max(now_ns, Ordering::Relaxed);
        if session.check_post_auth_rate_limit(now_ns).is_some() {
            return Entrance::Refused(SessionRefusal::RateLimited);
        }
        Entrance::Admitted(AdmittedRequest::new(session, Arc::clone(entry), permit))
    }

    /// Unused for longer than the listener allows, with no request running.
    fn is_idle(&self, entry: &KeySession, now_ns: u64) -> bool {
        let last_used = entry.last_used_ns.load(Ordering::Relaxed);
        now_ns.saturating_sub(last_used) > self.idle_limit_ns
            && self.services.families.active_admissions(&entry.identity) == 0
    }

    /// Two first requests at once open one session: the second waits at the
    /// entry of the key and finds it.
    fn current_or_open(
        &self,
        key_id: &str,
        holder: &KeyHolder,
        now_ns: u64,
    ) -> Result<Arc<KeySession>, SessionRefusal> {
        let known = |_: &String, entry: &Arc<KeySession>| Arc::clone(entry);
        if let Some(entry) = self.by_key.peek_with(key_id, known) {
            return Ok(entry);
        }
        let (entry, user) = match self.by_key.entry_sync(key_id.to_owned()) {
            Entry::Occupied(occupied) => return Ok(Arc::clone(occupied.get())),
            Entry::Vacant(vacant) => {
                let (entry, user) = self.open(holder, now_ns)?;
                vacant.insert_entry(Arc::clone(&entry));
                (entry, user)
            }
        };
        show_sessions(self.open.fetch_add(1, Ordering::AcqRel) + 1);
        let sid = entry.identity.as_bytes();
        audit_session_opened(&self.services.audit, &user, &entry.kid, sid, now_ns);
        self.record_key_use(holder, now_ns);
        Ok(entry)
    }

    /// Open the family and its session row as a key login does. Returns the
    /// name of the account beside the session.
    fn open(
        &self,
        holder: &KeyHolder,
        now_ns: u64,
    ) -> Result<(Arc<KeySession>, String), SessionRefusal> {
        let JackServices {
            families,
            sessions,
            user_dir,
            ..
        } = &self.services;
        let state = user_dir
            .state_by_user_id(&holder.user_id)
            .ok_or(SessionRefusal::NotAdmitted)?;
        let opened = families
            .open_family(self.new_family(holder), now_ns)
            .map_err(|error| match error {
                FamilyError::UserLimitReached | FamilyError::NodeLimitReached => {
                    SessionRefusal::SessionLimit
                }
                _ => SessionRefusal::Unavailable,
            })?;
        for evicted in &opened.evicted {
            self.release(evicted);
        }
        let identity = opened.internal_identity;
        let user = state.username.clone();
        let session = Session::new(
            holder.user_id,
            state.username,
            SessionPermissions::new(state.superuser, state.replicator, state.roles),
            TransportKind::Jack,
            BindingMode::None,
            [0; 32],
            now_ns,
        );
        match sessions.admit(*identity.as_bytes(), session, now_ns, MAX_SESSIONS_PER_USER) {
            Admission::Admitted { evicted, .. } => {
                for sid in &evicted {
                    self.release(&SessionIdentity::from_bytes(*sid));
                }
            }
            Admission::Rejected(_) => {
                families.revoke_family(&identity);
                return Err(SessionRefusal::SessionLimit);
            }
        }
        // A revocation commits before it looks for sessions: it finds this one,
        // or it is seen here.
        let admitted = families
            .snapshot_for_handle(&opened.handle)
            .is_some_and(|family| user_dir.session_admission(&family).is_some());
        if !admitted {
            self.release(&identity);
            return Err(SessionRefusal::NotAdmitted);
        }
        let entry = KeySession {
            holder: holder.user_id,
            kid: holder.kid.clone(),
            credential_epoch: holder.credential_epoch,
            identity,
            handle: opened.handle,
            last_used_ns: AtomicU64::new(now_ns),
        };
        Ok((Arc::new(entry), user))
    }

    fn new_family(&self, holder: &KeyHolder) -> NewFamily {
        NewFamily {
            user_id: holder.user_id,
            credential_id: holder.kid.clone(),
            credential_epoch: holder.credential_epoch,
            audience: self.audience.clone(),
            origin: None,
            binding: SessionBindingProfile::new(
                listener_profile_name(TransportKind::Jack).to_owned(),
                TransportKind::Jack,
                BindingMode::None,
                [0; 32],
            ),
            holder: HolderVerifier::Ed25519(UserPublicKey::from_bytes(holder.public_key)),
        }
    }

    /// The usage stamp is flushed to disk, so it is written off the async
    /// workers. Detached by design: shutdown waits for the job.
    fn record_key_use(&self, holder: &KeyHolder, now_ns: u64) {
        let user_dir = Arc::clone(&self.services.user_dir);
        let Some(job) = user_dir
            .background_jobs()
            .try_start(JobKind::DirectoryWrite)
        else {
            return;
        };
        let (user_id, kid) = (holder.user_id, holder.kid.clone());
        drop(tokio::task::spawn_blocking(job.cover_blocking(move || {
            if let Err(error) = user_dir.record_auth_key_use(&user_id, &kid, now_ns) {
                tracing::warn!(%error, "the use of a login key was not recorded");
            }
        })));
    }

    /// End everything the server holds for a session: family, row, transaction
    /// and cursors.
    fn release(&self, identity: &SessionIdentity) {
        self.services.handler.release_session(identity.as_bytes());
    }

    /// End the session of a key and forget it, unless it was replaced already.
    fn end(&self, key_id: &str, entry: &Arc<KeySession>) {
        self.release(&entry.identity);
        let forgotten = self
            .by_key
            .remove_if_sync(key_id, |current| Arc::ptr_eq(current, entry));
        if forgotten {
            show_sessions(self.open.fetch_sub(1, Ordering::AcqRel) - 1);
        }
    }

    /// End what has idled out and forget what was ended elsewhere.
    pub(in crate::engine::server::jack) fn sweep(&self) {
        let Ok(now) = UnixNanos::try_now() else {
            return;
        };
        self.end_where(|entry| {
            self.is_idle(entry, now.0) || !self.services.families.has_family(&entry.identity)
        });
    }

    /// End every session. For the end of the listener, once no request runs.
    pub(in crate::engine::server::jack) fn end_all(&self) {
        self.end_where(|_| true);
    }

    fn end_where(&self, over: impl Fn(&KeySession) -> bool) {
        let mut ended = Vec::new();
        self.by_key.iter_sync(|key_id, entry| {
            if over(entry) {
                ended.push((key_id.clone(), Arc::clone(entry)));
            }
            true
        });
        for (key_id, entry) in ended {
            self.end(&key_id, &entry);
        }
    }
}
