//! Typed service-receipt DTOs for map-valued admin results (FK1 map-results freeze).

mod access_tree;
mod buffer_config;
mod describe_function;
mod list_directory;
mod replication_catalogue;
mod repo_receipt;

pub use access_tree::{
    AccessAckReceipt, AccessGroup, AccessPrincipal, AccessPrincipals, AccessReceiptDto,
    AccessTreeNode, AccessTreeReceipt, ChgrpAckReceipt, ChmodAckReceipt, ChownAckReceipt,
};
pub use buffer_config::{BufferConfigOpKind, BufferConfigReceipt};
pub use describe_function::{
    DescribeFunctionReceipt, DescribeFunctionState, DescribeFunctionTier, FunctionTierKind,
    FunctionTierMode, FunctionUpgradeState, FunctionValidatorReceiptDto,
};
pub use list_directory::{
    FunctionDirectoryEntry, ListDirectoryReceipt, ListValidatorsReceipt, UserDirectoryEntry,
    ValidatorBindingRow, ValidatorDirectoryEntry,
};
pub use replication_catalogue::{
    BindingDestination, ListPublicationsReceipt, ListSubscriptionsReceipt, PublicationCatalogueRow,
    PublicationScope, SeedIdentityRow, SeedReceiptRow, SubscriptionCatalogueRow,
};
pub use repo_receipt::{
    AlterRepoDurabilityReceipt, DescribeRepoReceipt, RepoDurability, RepoReceiptDto,
    RepoReplicationServe, RepoRetentionOverflow, RepoWalCommit,
};
