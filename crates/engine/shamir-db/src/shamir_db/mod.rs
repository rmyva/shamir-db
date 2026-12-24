mod gateway;
pub mod system_store;
#[cfg(test)]
mod tests;

pub(crate) mod execute;
#[path = "execute/repo_admin/repo_durability/mod.rs"]
pub(crate) mod repo_durability;
// Preserve the existing public shamir_db::shamir_db module path.
#[allow(clippy::module_inception)]
pub mod shamir_db;

/// Shared test helper (included once; test modules import it via
/// `crate::shamir_db::dict_scope`) — a `#[path]` include per test file
/// compiles one dead-code-checking copy per include site.
#[cfg(test)]
pub(crate) use execute::dict_scope;

pub use gateway::curl_gateway;
pub use gateway::curl_gateway::CurlNetGateway;
pub use gateway::online_backup::{OnlineBackupAdminError, OnlineBackupAdminPort};
pub use gateway::ports;
pub use gateway::ports::{
    PortError, PortErrorKind, PrincipalInfo, PrincipalResolver, RepoAdminObserver, UserAdminPort,
};
pub use shamir_db::ChangelogDeliveryGate;
pub use shamir_db::ChangelogReceiver;
pub use shamir_db::DictionaryPass;
pub use shamir_db::FunctionSource;
pub use shamir_db::ShamirDb;
pub use shamir_db::{FunctionDescription, FunctionExport, FunctionState};
pub use system_store::{SystemStore, SystemStoreConfig};
