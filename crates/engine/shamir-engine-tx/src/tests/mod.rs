pub mod commit;
pub mod cross_protocol;
pub mod drain;
pub mod preparation;
pub mod recovery;
pub mod replication;

// Compiled by the facade (`shamir-engine/src/tx/mod.rs`): everything here and
// in the sibling `tests/` directories mounted below needs `RepoInstance`.
#[path = "commit/publication/journal_publish_order_tests.rs"]
pub mod journal_publish_order_tests;

#[path = "../recovery/clean_horizon/tests/mod.rs"]
pub mod clean_horizon_tests;
#[path = "../recovery/cold_reconcile/tests/mod.rs"]
pub mod cold_reconcile_tests;
#[path = "../replication/follower_durability/tests/broadcast_notify_tests.rs"]
pub mod follower_broadcast_notify_tests;
#[path = "../replication/follower_durability/tests/gap_tests.rs"]
pub mod follower_gap_tests;
#[path = "../replication/follower_durability/receipt/tests/mod.rs"]
pub mod follower_receipt_tests;
#[path = "../drain/drainer/orphan_repair/tests/mod.rs"]
pub mod orphan_repair_tests;
#[path = "../recovery/cold_reconcile/lifecycle/tests/repository_shutdown_tests.rs"]
pub mod repository_shutdown_tests;
#[path = "../commit/acknowledgement/tests/visibility_metrics_tests.rs"]
pub mod visibility_metrics_tests;
