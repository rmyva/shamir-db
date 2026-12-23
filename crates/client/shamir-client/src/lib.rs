//! ShamirDB Rust client SDK.
//!
//! Wraps the production handshake (`shamir-connect`) and TLS transport
//! (`shamir-transport-tcp`) into a small ergonomic surface:
//!
//! ```no_run
//! # use shamir_client::{Client, ConnectOptions};
//! # use zeroize::Zeroizing;
//! # async fn demo() -> Result<(), shamir_client::ClientError> {
//! let client = Client::connect(ConnectOptions {
//!     addr: "127.0.0.1:3742".parse().unwrap(),
//!     server_name: "localhost".into(),
//!     username: "admin".into(),
//!     password: Zeroizing::new(b"correct horse battery staple".to_vec()),
//!     accept_new_host: true,
//!     trusted_pin: None,
//!     connect_timeout: None,
//!     handshake_timeout: None,
//!     request_timeout: None,
//! })
//! .await?;
//!
//! client.ping().await?;
//! client.close().await;
//! # Ok(()) }
//! ```
//!
//! # Writing and reading by name
//!
//! The wire carries field ids. [`Client::execute_named`] registers the names a
//! batch uses, lowers it, sends it and returns rows keyed by names:
//!
//! ```no_run
//! # use shamir_client::builder::{query::Query, response::BatchResponseExt};
//! # use shamir_client::builder::write::{doc, insert};
//! # use shamir_client::{Client, QueryValue};
//! # async fn demo(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
//! let reply = client
//!     .execute_named("shop", |batch, names| {
//!         let main = names.repo("main");
//!         let ann = doc().set("name", "Ann")?.set("age", 41)?;
//!         batch.try_insert("add", insert("users").row(ann), &main)?;
//!         let adults = Query::from("users").with_scope(main).where_gt("age", 18);
//!         Ok(batch.try_query("adults", adults)?)
//!     })
//!     .await?;
//! let adults: Vec<QueryValue> = reply.response.rows_as(&reply.handles)?;
//! # let _ = adults; Ok(()) }
//! ```
//!
//! [`Client::execute`] is the numeric path underneath, for bindings and tools.
//!
//! The SDK is the same code path the reference Rust integration tests
//! exercise; the napi-rs Node binding (`shamir-client-node`) wraps this
//! surface 1:1, so all language clients share one implementation of
//! TLS+SCRAM+envelope handling.

mod client;
#[path = "visibility/repo_admin.rs"]
mod client_repo_admin;
mod error;
pub mod interner_cache;
mod receipts;

// Topical home under `receipts/` (outcome resolution); declared at the
// crate root via `#[path]` — no dependency on `receipts` internals.
#[path = "receipts/schema_migration/mod.rs"]
pub mod schema_migration;

#[cfg(test)]
mod tests;

pub use client::cursor_stream;
pub use client::cursor_stream::CursorStream;
pub use client::subscription;
pub use client::subscription::SubscriptionHandle;
pub use client::WssTrust;
pub use client::{
    batch_deadline, bound_until, effective_timeout, is_long_operation, request_deadline,
    resolve_host, BrowserWsOptions, Client, ConnectLocalOptions, ConnectOptions, CredentialKey,
    CredentialSigner, KeyConnectOptions, KeyEnrollmentChallenge, KeyLocalOptions,
    ReconnectLocalOptions, ReconnectOptions, ReconnectState, RestPreparedRequest, RestSession,
    SignFuture, Signable, SignerError, DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT,
    DEFAULT_REQUEST_TIMEOUT,
};
pub mod visibility;
pub use error::{
    rendered_limit, ClientError, CloseCause, IdentityFailure, PendingRotation, ServerIdentityChange,
};
pub use interner_cache::{DictionaryCache, FieldMap, InternerCacheRegistry};
// The path by name: build against `NameScopes`, get rows keyed by names.
pub use interner_cache::{
    NameScopes, NamedBatch, NamedBuildError, NamedChange, NamedPush, NamedPushData, NamedReply,
    NamedSubscription,
};
pub use receipts::{
    extract_receipts, reconcile_receipts, AliasReceipt, ClientAction, LostOutcome, RepoObservation,
};
pub use schema_migration::{
    ApplicationMigrationSet, MigrationError, MigrationStatus, PrefixCoverage, UnknownApply,
    UnknownApplyResolution,
};
pub use shamir_query_types::admin::ChangesSinceResponse;
// Online logical-dump export receipts (R3 step 2b), re-exported so callers
// name them without a direct `shamir-query-types` dependency.
pub use shamir_query_types::admin::{
    ExportCancelReceipt, ExportFailure, ExportPhase, ExportStartReceipt, ExportStatusReceipt,
};
pub use visibility::{
    CommitResult, Transaction, TransactionInfo, TxOpened, VisibilityPendingReason, VisibilityState,
    VisibilityWait,
};

// Re-export the wire payloads so callers don't need to depend on
// `shamir-query-types` directly.
pub use shamir_query_types::admin::{BufferConfigDto, BufferConfigPatch};
pub use shamir_query_types::batch::{
    BatchOp, BatchRequest, BatchResponse, IsolationLevel, TransactionAbortReason, TransactionStatus,
};
pub use shamir_query_types::durability::DurabilityOverride;
// The authority rule of key login, for callers that know the dialled host.
pub use shamir_connect::common::key_login::canonical_authority;
// The public half of a login key, a subscription's push and a record id.
pub use shamir_connect::common::credential::UserPublicKey;
pub use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
pub use shamir_types::types::record_id::RecordId;

// Typed service reply projections (reply ids 11, 12, 15, 16, 17, 20, 26, 27)
// re-exported so callers can name every parameter and result without a
// direct `shamir-query-types` dependency.
pub use shamir_query_types::read::receipts::{
    AccessAckReceipt, AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode,
    AccessTreeReceipt, AlterRepoDurabilityReceipt, BackupProgress, BackupReceiptDto,
    BackupRepoProgress, BackupSchedule, BackupScheduleLastRun, BackupScheduleRuns,
    BindingDestination, BufferConfigOpKind, BufferConfigReceipt, CancelBackupReceipt,
    ChgrpAckReceipt, ChmodAckReceipt, ChownAckReceipt, DescribeFunctionReceipt,
    DescribeFunctionState, DescribeFunctionTier, DescribeRepoReceipt, FunctionDirectoryEntry,
    FunctionTierKind, FunctionTierMode, FunctionUpgradeState, FunctionValidatorReceiptDto,
    ListDirectoryReceipt, ListPublicationsReceipt, ListSubscriptionsReceipt, ListValidatorsReceipt,
    PublicationCatalogueRow, PublicationScope, RepoDurability, RepoReceiptDto,
    RepoReplicationServe, RepoRetentionOverflow, RepoWalCommit, SeedIdentityRow, SeedReceiptRow,
    StartBackupReceipt, StatusBackupReceipt, SubscriptionCatalogueRow, UserDirectoryEntry,
    ValidatorBindingRow, ValidatorDirectoryEntry,
};
pub use shamir_query_types::wire::{
    ActiveKeysChoice, AuthKeyAlgorithm, AuthKeyView, DbRequest, DbResponse,
    CURRENT_QUERY_LANG_VERSION,
};
pub use shamir_query_types::write::DVal;
pub use shamir_types::types::value::QueryValue;

// Re-export the fluent query builder under `shamir_client::builder` so a
// single `shamir-client` dependency gives callers both the transport and the
// request/response ergonomics:
//
//   use shamir_client::builder::{query::Query, batch::Batch};
//   use shamir_client::builder::{filter::*, val::*, response::BatchResponseExt};
//   let req = Batch::new().query("u", Query::from("users")).build();
//   let resp = client.execute("db", req).await?;
//   let users: Vec<User> = resp.rows_as("u")?;
pub use shamir_query_builder as builder;
