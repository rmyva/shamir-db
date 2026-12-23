//! ListSubscriptions (reply id 11) and ListPublications (reply id 12) catalogue rows.
//!
//! Row member indexes mirror the production catalogue records in
//! `admin_db/admin_replication.rs` (and the `SeedCatalogueLiveStatus` key table
//! in `admin/types/repl/seed_subscription/catalogue_row.rs`). Object names
//! (db, repo, publication, profile, state) are strings, never field paths.

use crate::read::receipts::base::numeric_wire::numeric_serde_fields;

/// Reply id 11: `{0: [SubscriptionCatalogueRow]}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListSubscriptionsReceipt {
    pub subscriptions: Vec<SubscriptionCatalogueRow>,
}

/// One `subscriptions` catalogue record (members 0-13).
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionCatalogueRow {
    pub name: String,
    pub upstream: String,
    pub publication: String,
    pub profile: String,
    pub binding_version: u64,
    pub binding_generation: u64,
    pub binding_destinations: Vec<BindingDestination>,
    pub state: String,
    pub seed_receipt: Option<Option<SeedReceiptRow>>,
    pub resync_from_receipt: Option<Option<SeedReceiptRow>>,
    pub quarantined: Option<Option<bool>>,
    pub last_terminal_reason: Option<Option<String>>,
    pub status_message: Option<Option<String>>,
    pub seed_resume_validated: Option<Option<bool>>,
}

/// A durable Pull destination pair (`{0: db, 1: repo}`).
#[derive(Debug, Clone, PartialEq)]
pub struct BindingDestination {
    pub db: String,
    pub repo: String,
}

/// Seed source receipt carried on a bound subscription row.
#[derive(Debug, Clone, PartialEq)]
pub struct SeedReceiptRow {
    pub artifact_digest: String,
    pub source_db: String,
    pub source_repo: String,
    pub source_identity: SeedIdentityRow,
    pub schema_digest: String,
    pub source_version: u64,
    pub local_baseline: u64,
}

/// Source repository identity of a seed receipt.
#[derive(Debug, Clone, PartialEq)]
pub struct SeedIdentityRow {
    pub lineage_id: [u8; 16],
    pub history_epoch: u64,
}

/// Reply id 12: `{0: [PublicationCatalogueRow]}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListPublicationsReceipt {
    pub publications: Vec<PublicationCatalogueRow>,
}

/// One `publications` catalogue record (`{0: name, 1: [scope]}`).
#[derive(Debug, Clone, PartialEq)]
pub struct PublicationCatalogueRow {
    pub name: String,
    pub scopes: Vec<PublicationScope>,
}

/// One publication scope (`{0: db, 1: repo?, 2: table?}`).
#[derive(Debug, Clone, PartialEq)]
pub struct PublicationScope {
    pub db: String,
    pub repo: Option<Option<String>>,
    pub table: Option<Option<String>>,
}

mod numeric {
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorListSubscriptions {
        pub subscriptions: Vec<super::SubscriptionCatalogueRow>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorSubscriptionRow {
        pub name: String,
        pub upstream: String,
        pub publication: String,
        pub profile: String,
        pub binding_version: u64,
        pub binding_generation: u64,
        pub binding_destinations: Vec<super::BindingDestination>,
        pub state: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub seed_receipt: Option<Option<super::SeedReceiptRow>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub resync_from_receipt: Option<Option<super::SeedReceiptRow>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub quarantined: Option<Option<bool>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub last_terminal_reason: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub status_message: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub seed_resume_validated: Option<Option<bool>>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorBindingDestination {
        pub db: String,
        pub repo: String,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorSeedReceiptRow {
        pub artifact_digest: String,
        pub source_db: String,
        pub source_repo: String,
        pub source_identity: super::SeedIdentityRow,
        pub schema_digest: String,
        pub source_version: u64,
        pub local_baseline: u64,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorSeedIdentityRow {
        pub lineage_id: [u8; 16],
        pub history_epoch: u64,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorListPublications {
        pub publications: Vec<super::PublicationCatalogueRow>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorPublicationRow {
        pub name: String,
        pub scopes: Vec<super::PublicationScope>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorPublicationScope {
        pub db: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub repo: Option<Option<String>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub table: Option<Option<String>>,
    }
}

numeric_serde_fields!(
    ListSubscriptionsReceipt,
    numeric,
    MirrorListSubscriptions,
    [subscriptions]
);
numeric_serde_fields!(
    SubscriptionCatalogueRow,
    numeric,
    MirrorSubscriptionRow,
    [
        name,
        upstream,
        publication,
        profile,
        binding_version,
        binding_generation,
        binding_destinations,
        state,
        seed_receipt,
        resync_from_receipt,
        quarantined,
        last_terminal_reason,
        status_message,
        seed_resume_validated
    ]
);
numeric_serde_fields!(
    BindingDestination,
    numeric,
    MirrorBindingDestination,
    [db, repo]
);
numeric_serde_fields!(
    SeedReceiptRow,
    numeric,
    MirrorSeedReceiptRow,
    [
        artifact_digest,
        source_db,
        source_repo,
        source_identity,
        schema_digest,
        source_version,
        local_baseline
    ]
);
numeric_serde_fields!(
    SeedIdentityRow,
    numeric,
    MirrorSeedIdentityRow,
    [lineage_id, history_epoch]
);
numeric_serde_fields!(
    ListPublicationsReceipt,
    numeric,
    MirrorListPublications,
    [publications]
);
numeric_serde_fields!(
    PublicationCatalogueRow,
    numeric,
    MirrorPublicationRow,
    [name, scopes]
);
numeric_serde_fields!(
    PublicationScope,
    numeric,
    MirrorPublicationScope,
    [db, repo, table]
);
