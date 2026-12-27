//! `tx::apply_replicated`: follower apply entry point and its outcome types.

pub use shamir_engine_tx::apply_replicated::table_sources::{
    follow_source_tables, record_seeded_sources, trusted_tables, unrecorded_tables,
};
pub use shamir_engine_tx::apply_replicated::{
    apply_replicated_batch, ApplyOutcome, ApplyPolicy, ApplyRejectReason,
};

pub mod follower_durability {
    pub use shamir_engine_tx::follower_durability::in_flight_range;

    #[cfg(feature = "test-util")]
    pub use shamir_engine_tx::follower_durability::test_seam;

    pub(crate) use shamir_engine_tx::follower_durability::*;
}
