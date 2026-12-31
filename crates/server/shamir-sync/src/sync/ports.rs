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
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_db::{PortError, PortErrorKind, PrincipalInfo, PrincipalResolver, UserAdminPort};
use shamir_server_security::background::JobKind;

use shamir_server_security::user_directory::{
    derive_scram_record_gated, is_name_taken, refuse_reserved_roles, ScramDerivationError,
    ScramDerivationGate, UserDirectoryState,
};
use shamir_types::access::principal64;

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
            .map_err(|error| PortError::new(PortErrorKind::Storage, error.to_string()))?
            .map_err(port_error)
    }

    /// [`Self::write`] on the account called `name`, given the name it is
    /// stored under.
    async fn write_account(
        &self,
        name: &str,
        op: impl FnOnce(&FjallUserDirectory, &str) -> Result<bool, Error> + Send + 'static,
    ) -> Result<(), PortError> {
        let name = name.to_owned();
        self.write(move |dir| {
            let stored = dir.stored_name(&name)?.ok_or(Error::UserNotFound)?;
            op(dir, &stored).map(drop)
        })
        .await
    }
}

fn port_error(error: Error) -> PortError {
    let kind = match &error {
        Error::UserNotFound => PortErrorKind::UserNotFound,
        Error::InvalidUsername(_) => PortErrorKind::InvalidUsername,
        taken if is_name_taken(taken) => PortErrorKind::UserExists,
        Error::Encoding(_) | Error::StorageFailed => PortErrorKind::Storage,
        _ => PortErrorKind::Other,
    };
    PortError::new(kind, error.to_string())
}

fn principal((principal64, state): (u64, UserDirectoryState)) -> PrincipalInfo {
    PrincipalInfo {
        principal64,
        name: state.username,
        user_id: state.user_id,
        database: state.database,
        superuser: state.superuser,
    }
}

fn principal_if_name_matches(
    stored: &str,
    user_id: [u8; 16],
    state: UserDirectoryState,
) -> Option<PrincipalInfo> {
    (state.username == stored).then(|| principal((principal64(user_id), state)))
}

impl DirectoryPorts {
    #[cfg(test)]
    fn state_by_id_checked_name(
        &self,
        user_id: &[u8; 16],
        expected: &str,
    ) -> Option<PrincipalInfo> {
        let state = self.dir.state_by_user_id(user_id)?;
        (state.username == expected).then(|| principal((principal64(*user_id), state)))
    }
}

impl PrincipalResolver for DirectoryPorts {
    fn resolve(&self, principal64_key: u64) -> Option<PrincipalInfo> {
        let state = self.dir.resolve_by_principal64(principal64_key)?;
        Some(principal((principal64_key, state)))
    }

    fn resolve_by_name(&self, name: &str) -> Option<PrincipalInfo> {
        let stored = self.dir.stored_name(name).ok().flatten()?;
        let user_id = self.dir.user_id(&stored)?;
        let state = self.dir.state_by_user_id(&user_id)?;
        principal_if_name_matches(&stored, user_id, state)
    }

    fn list(&self) -> Vec<PrincipalInfo> {
        let entries = match self.dir.list_all() {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };
        entries.into_iter().map(principal).collect()
    }
}

#[cfg(test)]
#[path = "ports_tests.rs"]
mod tests;

#[async_trait::async_trait]
impl UserAdminPort for DirectoryPorts {
    async fn create_user(
        &self,
        name: &str,
        password: &str,
        roles: Vec<String>,
        database: Option<String>,
    ) -> Result<[u8; 16], PortError> {
        // The directory refuses a reserved name too; asking first spares the
        // expensive derivation.
        refuse_reserved_roles(&roles).map_err(port_error)?;
        // The login looks for this form of the name, and so does every request
        // about the account.
        let name = NormalizedUsername::from_raw(name).map_err(port_error)?;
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
        self.write(move |dir| {
            dir.insert_with_roles(name.as_str().to_owned(), record, roles, database)
        })
        .await
    }

    async fn drop_user(&self, name: &str) -> Result<bool, PortError> {
        self.dir
            .user_id(name)
            .ok_or_else(|| port_error(Error::UserNotFound))?;
        let name = name.to_owned();
        self.write(move |dir| dir.remove(&name)).await
    }

    async fn grant_role(&self, user: &str, role: &str) -> Result<(), PortError> {
        let now_ns = now_ns_for_port()?;
        let role = role.to_owned();
        self.write_account(user, move |dir, stored| {
            dir.grant_role(stored, &role, now_ns)
        })
        .await
    }

    async fn revoke_role(&self, user: &str, role: &str) -> Result<(), PortError> {
        let now_ns = now_ns_for_port()?;
        let role = role.to_owned();
        self.write_account(user, move |dir, stored| {
            dir.revoke_role(stored, &role, now_ns)
        })
        .await
    }

    async fn set_superuser(&self, user: &str, on: bool) -> Result<(), PortError> {
        let now_ns = now_ns_for_port()?;
        self.write_account(user, move |dir, stored| {
            dir.set_superuser(stored, on, now_ns)
        })
        .await
    }
}
