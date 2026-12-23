//! Ending live sessions: their family and socket, REST nonces, session row,
//! interactive transaction and cursors. Logout, kick, every revocation and
//! family expiry go through here.

use std::sync::{Arc, OnceLock, Weak};

use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::SessionStore;

use crate::cursor_registry::CursorRegistry;
use crate::engine::db_handler::handler::ShamirDbHandler;
use crate::server::RestControl;
use crate::tx_registry::TxRegistry;
use crate::user_directory::{FjallUserDirectory, SessionFence};

/// The places that hold something of a live session.
pub(in crate::engine::db_handler) struct SessionCut {
    pub(in crate::engine::db_handler) session_store: Option<Arc<SessionStore>>,
    pub(in crate::engine::db_handler) family_store: Option<Arc<SessionFamilyStore>>,
    pub(in crate::engine::db_handler) tx_registry: Arc<TxRegistry>,
    pub(in crate::engine::db_handler) cursor_registry: Arc<CursorRegistry>,
    pub(in crate::engine::db_handler) rest_control: Arc<OnceLock<RestControl>>,
}

impl SessionCut {
    /// End one session. Its connection stops reading, its subscriptions die
    /// with it, its cursors and open transaction are dropped; a transaction
    /// already committing finishes. Returns whether there was anything to end.
    pub(in crate::engine::db_handler) fn end(&self, identity: &SessionIdentity) -> bool {
        // The family goes first: a login or reconnect that stores a row
        // afterwards finds the family gone and takes the row back.
        let family = self
            .family_store
            .as_deref()
            .is_some_and(|store| store.end_family(identity));
        // Its REST session goes with it.
        if let Some(rest) = self.rest_control.get() {
            rest.cancel_nonces(identity);
        }
        let sid = identity.as_bytes();
        let row = self
            .session_store
            .as_deref()
            .and_then(|store| store.remove(sid));
        // Marked before the collection below: a request opening a transaction
        // or a cursor concurrently is either collected here or sees the mark.
        if let Some(session) = &row {
            session.mark_ended();
        }
        drop(self.tx_registry.remove_for_session(sid));
        drop(self.cursor_registry.remove_all_for_session(sid));
        family || row.is_some()
    }

    /// Every session of a user: the families, connected or not, and any
    /// session row without one. Read from the per-user indexes.
    pub(in crate::engine::db_handler) fn sessions_of(
        &self,
        user_id: &[u8; 16],
    ) -> Vec<SessionIdentity> {
        let mut all = self
            .family_store
            .as_deref()
            .map(|store| store.family_ids_of_user(user_id))
            .unwrap_or_default();
        if let Some(store) = self.session_store.as_deref() {
            for sid in store.snapshot_by_user(user_id) {
                let identity = SessionIdentity::from_bytes(sid);
                if !all.contains(&identity) {
                    all.push(identity);
                }
            }
        }
        all
    }

    /// Revocations written to `directory` end sessions from here on.
    pub(in crate::engine::db_handler) fn watch(&self, directory: &FjallUserDirectory) {
        directory.install_session_fence(Box::new(self.watched()));
    }

    /// The same stores, held weakly.
    fn watched(&self) -> WatchedStores {
        WatchedStores {
            session_store: self.session_store.as_ref().map(Arc::downgrade),
            family_store: self.family_store.as_ref().map(Arc::downgrade),
            tx_registry: Arc::downgrade(&self.tx_registry),
            cursor_registry: Arc::downgrade(&self.cursor_registry),
            rest_control: Arc::downgrade(&self.rest_control),
        }
    }

    /// Whether `directory` still admits the session.
    fn admitted(&self, directory: &FjallUserDirectory, identity: &SessionIdentity) -> bool {
        match self.family_store.as_deref() {
            Some(families) => families
                .snapshot_of(identity)
                .is_some_and(|family| directory.session_admission(&family).is_some()),
            // No families to judge by: the row's age against the account.
            None => self
                .session_store
                .as_deref()
                .and_then(|store| store.peek(identity.as_bytes()))
                .is_some_and(|row| {
                    directory
                        .state_by_user_id(&row.user_id)
                        .is_some_and(|state| state.admits_session_opened_at(row.created_at_ns))
                }),
        }
    }
}

/// The directory's view of a [`SessionCut`]: weak, so it keeps no store alive.
struct WatchedStores {
    session_store: Option<Weak<SessionStore>>,
    family_store: Option<Weak<SessionFamilyStore>>,
    tx_registry: Weak<TxRegistry>,
    cursor_registry: Weak<CursorRegistry>,
    rest_control: Weak<OnceLock<RestControl>>,
}

impl WatchedStores {
    /// `None` once the server that held the stores is gone.
    fn cut(&self) -> Option<SessionCut> {
        Some(SessionCut {
            session_store: self.session_store.as_ref().and_then(Weak::upgrade),
            family_store: self.family_store.as_ref().and_then(Weak::upgrade),
            tx_registry: self.tx_registry.upgrade()?,
            cursor_registry: self.cursor_registry.upgrade()?,
            rest_control: self.rest_control.upgrade()?,
        })
    }
}

impl SessionFence for WatchedStores {
    fn account_written(&self, directory: &FjallUserDirectory, user_id: &[u8; 16]) {
        let Some(cut) = self.cut() else { return };
        for identity in cut.sessions_of(user_id) {
            if !cut.admitted(directory, &identity) {
                cut.end(&identity);
            }
        }
    }
}

impl ShamirDbHandler {
    pub(in crate::engine::db_handler) fn session_cut(&self) -> SessionCut {
        SessionCut {
            session_store: self.session_store.clone(),
            family_store: self.family_store.clone(),
            tx_registry: Arc::clone(&self.tx_registry),
            cursor_registry: Arc::clone(&self.cursor_registry),
            rest_control: Arc::clone(&self.rest_control),
        }
    }

    /// Drop what is held for a session outside `families` when its family
    /// expires. The hook keeps no store alive.
    pub(crate) fn drop_state_of_expired_sessions(&self, families: &SessionFamilyStore) {
        let mut cut = self.session_cut();
        // The family is already ended when the hook runs.
        cut.family_store = None;
        let watched = cut.watched();
        families.set_expiry_hook(move |identity| {
            if let Some(cut) = watched.cut() {
                cut.end(identity);
            }
        });
    }

    /// Fence this handler's user directory with its session stores.
    pub(in crate::engine::db_handler) fn watch_revocations(&self) {
        if let Some(admin) = self.admin.as_ref() {
            self.session_cut().watch(&admin.user_dir);
        }
    }
}
