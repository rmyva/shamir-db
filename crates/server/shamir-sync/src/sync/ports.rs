//! Identity-seam adapter (task #559): implements shamir-db's
//! [`PrincipalResolver`] + [`UserAdminPort`] over the real
//! [`FjallUserDirectory`]. Injected into [`ShamirDb`] at boot so the
//! engine's user-admin handlers and principal introspection reach the
//! durable directory instead of shamir-db's own retired Store B.
//!
//! [`ShamirDb`]: shamir_db::ShamirDb

use std::sync::Arc;

use shamir_connect::common::error::{EnvironmentError, Error};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_db::{PortError, PrincipalInfo, PrincipalResolver, UserAdminPort};
use shamir_server_security::background::JobKind;

use shamir_server_security::user_directory::{
    derive_scram_record_gated, ScramDerivationError, ScramDerivationGate,
};

use crate::user_directory::FjallUserDirectory;

/// Clock read for the user-admin port (RV-CONNECT-387EAA05): a clock
/// failure maps to `PortError::other` — the timestamp is never fabricated.
pub fn now_ns_for_port() -> Result<u64, PortError> {
    map_clock_to_port(UnixNanos::try_now().map(UnixNanos::as_u64))
}

/// Clock-injected core (private to tests via `pub(crate)`): maps a clock
/// result to the port error domain.
pub fn map_clock_to_port(clock: Result<u64, EnvironmentError>) -> Result<u64, PortError> {
    clock.map_err(|error| PortError::other(error.to_string()))
}

/// Thin adapter wrapping a shared [`FjallUserDirectory`] handle. Carries the
/// KDF params used for new-user Argon2id derivation (mirrors `AdminGlue`'s
/// `kdf` field — the port owns user creation end-to-end, so it needs its
/// own copy rather than reaching back into `AdminGlue`) plus the boot's
/// [`ScramDerivationGate`], so gated derivations share the global Argon2
/// concurrency budget instead of bypassing it.
pub struct DirectoryPorts {
    dir: Arc<FjallUserDirectory>,
    kdf: KdfParams,
    gate: Arc<ScramDerivationGate>,
}

impl DirectoryPorts {
    pub fn new(
        dir: Arc<FjallUserDirectory>,
        kdf: KdfParams,
        gate: Arc<ScramDerivationGate>,
    ) -> Self {
        Self { dir, kdf, gate }
    }

    /// Convenience: build the `Arc<dyn ...>` pair the boot path injects into
    /// `ShamirDb`. Both traits are implemented on the SAME object (one
    /// directory handle backs both), so a single `Arc` is shared.
    pub fn into_trait_objects(self) -> (Arc<dyn UserAdminPort>, Arc<dyn PrincipalResolver>) {
        let arc = Arc::new(self);
        (
            arc.clone() as Arc<dyn UserAdminPort>,
            arc as Arc<dyn PrincipalResolver>,
        )
    }
}

impl DirectoryPorts {
    /// Run a directory write on a blocking thread: it fsyncs, and it ends the
    /// sessions it revokes before returning, so a dropped request cannot split
    /// the two. Shutdown waits for the thread; once it began, the write is
    /// refused.
    async fn write<T: Send + 'static>(
        &self,
        op: impl FnOnce(&FjallUserDirectory) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, PortError> {
        let dir = Arc::clone(&self.dir);
        let job = dir
            .background_jobs()
            .try_start(JobKind::DirectoryWrite)
            .ok_or_else(|| PortError::server_busy("the server is shutting down"))?;
        tokio::task::spawn_blocking(job.cover_blocking(move || op(&dir)))
            .await
            .map_err(|error| PortError::other(error.to_string()))?
            .map_err(|error| match error {
                Error::UserNotFound => PortError::user_not_found(error.to_string()),
                other => PortError::other(other.to_string()),
            })
    }
}

impl PrincipalResolver for DirectoryPorts {
    fn resolve(&self, principal64_key: u64) -> Option<PrincipalInfo> {
        let st = self.dir.resolve_by_principal64(principal64_key)?;
        Some(PrincipalInfo {
            principal64: principal64_key,
            name: st.username,
            user_id: st.user_id,
            database: st.database,
            superuser: st.superuser,
        })
    }

    fn list(&self) -> Vec<PrincipalInfo> {
        let entries = match self.dir.list_all() {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        entries
            .into_iter()
            .map(|(principal64, st)| PrincipalInfo {
                principal64,
                name: st.username,
                user_id: st.user_id,
                database: st.database,
                superuser: st.superuser,
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl UserAdminPort for DirectoryPorts {
    async fn create_user(
        &self,
        name: &str,
        password: &str,
        roles: Vec<String>,
        database: Option<String>,
    ) -> Result<[u8; 16], PortError> {
        // Reject the reserved "superuser" role BEFORE persisting anything —
        // `update_roles` enforces the same check (task #557), but checking
        // it here too avoids leaving a durably-persisted, roleless orphan
        // account behind a reported failure (the insert below cannot be
        // rolled back once committed).
        if roles.iter().any(|r| r == "superuser") {
            return Err(PortError::other(
                "\"superuser\" is a reserved role name — use SetSuperuser to grant/revoke superuser status",
            ));
        }
        // Argon2id derivation reuses the shared gated helper factored out
        // of `create_scram_user` (task #559 brief §3: don't duplicate a
        // third time), routed through the boot's derivation gate so the
        // Argon2 concurrency semaphore is honored. shamir-db never touches
        // SCRAM crypto.
        let record =
            derive_scram_record_gated(password.to_string(), self.kdf, Arc::clone(&self.gate))
                .await
                .map_err(|error| match error {
                    ScramDerivationError::Busy => PortError::server_busy(error.to_string()),
                    ScramDerivationError::Failed(msg) => PortError::other(msg),
                })?;
        let user_id = self
            .dir
            .insert_with_scope(name.to_string(), record, database)
            .map_err(|error| PortError::other(error.to_string()))?;
        if !roles.is_empty() {
            // now_ns=0: a brand-new user has no live sessions to invalidate.
            // The reserved-role check above means this can only fail on an
            // internal directory error, not on caller input.
            self.dir
                .update_roles(name, roles, 0)
                .map_err(|error| PortError::other(error.to_string()))?;
        }
        Ok(user_id)
    }

    async fn drop_user(&self, name: &str) -> Result<bool, PortError> {
        let name = name.to_owned();
        self.write(move |dir| dir.remove(&name)).await
    }

    async fn grant_role(&self, user: &str, role: &str) -> Result<(), PortError> {
        let now_ns = now_ns_for_port()?;
        let (user, role) = (user.to_owned(), role.to_owned());
        self.write(move |dir| dir.grant_role(&user, &role, now_ns).map(drop))
            .await
    }

    async fn revoke_role(&self, user: &str, role: &str) -> Result<(), PortError> {
        let now_ns = now_ns_for_port()?;
        let (user, role) = (user.to_owned(), role.to_owned());
        self.write(move |dir| dir.revoke_role(&user, &role, now_ns).map(drop))
            .await
    }

    async fn set_superuser(&self, user: &str, on: bool) -> Result<(), PortError> {
        let now_ns = now_ns_for_port()?;
        let user = user.to_owned();
        self.write(move |dir| dir.set_superuser(&user, on, now_ns).map(drop))
            .await
    }
}
