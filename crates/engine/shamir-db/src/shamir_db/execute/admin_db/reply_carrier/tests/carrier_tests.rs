//! The carrier register is keyed by the producing op, never by payload shape.
//!
//! Every assertion here is about one PRODUCER: two families that emit the
//! byte-identical `{"subscriptions": [row...]}` envelope must land in different
//! carriers, and a data read whose rows carry that same key must land in none.

use shamir_query_builder::ddl;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationApplyRequest, SchemaMigrationMetadata,
    SchemaMigrationPlanRequest, SchemaMigrationPredecessor, SchemaMigrationStatusRequest,
    SchemaMigrationSubmission, SchemaMigrationTarget,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::ReplyTypeId;

use super::super::{reply_carrier, AdminReplyCarrier};

fn target() -> SchemaMigrationTarget {
    SchemaMigrationTarget {
        database_identity: shamir_types::types::record_id::RecordId([7; 16]),
    }
}

fn predecessor() -> SchemaMigrationPredecessor {
    SchemaMigrationPredecessor {
        migration_id: None,
        ordinal: 0,
        checksum: [0; 32],
    }
}

fn metadata() -> SchemaMigrationMetadata {
    SchemaMigrationMetadata {
        id: "m1".to_string(),
        ordinal: 1,
        display_name: "m1".to_string(),
        canonical_version: 1,
    }
}

/// The live status family is the one registered slot this wrapper builds.
#[test]
fn status_family_is_the_live_typed_record() {
    assert_eq!(
        reply_carrier(&ddl::replication_status()),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SeedRepositoryStatusLive)
    );
}

/// `list_subscriptions` and `replication_status` emit the SAME outer
/// `subscriptions` key; only the status family has a registered id, so the
/// list families stay pending and can never become the status slot.
#[test]
fn list_families_stay_pending_although_they_share_the_status_envelope() {
    assert_eq!(
        reply_carrier(&ddl::list_subscriptions()),
        AdminReplyCarrier::PendingCarrier("list_subscriptions")
    );
    assert_eq!(
        reply_carrier(&ddl::list_publications()),
        AdminReplyCarrier::PendingCarrier("list_publications")
    );
}

/// Data whose rows carry a `subscriptions` field is row data: a read of the
/// very table the status family reports from is not a protocol slot.
#[test]
fn a_data_read_of_the_same_table_is_never_a_slot() {
    let read = BatchOp::Read(crate::query::read::ReadQuery::new("subscriptions"));
    assert_eq!(reply_carrier(&read), AdminReplyCarrier::NoSlot);
}

/// Changes-since and the three application-schema arms keep their registered
/// ids (4, 5, 6, 7) and never borrow another family's.
#[test]
fn registered_families_keep_their_own_ids() {
    assert_eq!(
        reply_carrier(&ddl::changes_since(7).build()),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::ChangesSinceResponseDeferred)
    );
    let status = BatchOp::ApplicationSchema(SchemaMigrationAdminOp::ApplicationSchemaStatus(
        SchemaMigrationStatusRequest {
            protocol_version: 1,
            target: target(),
        },
    ));
    assert_eq!(
        reply_carrier(&status),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationStatusResultDeferred)
    );
    let plan = BatchOp::ApplicationSchema(SchemaMigrationAdminOp::ApplicationSchemaPlan(
        SchemaMigrationPlanRequest {
            protocol_version: 1,
            target: target(),
            expected_predecessor: predecessor(),
            migrations: Vec::new(),
        },
    ));
    assert_eq!(
        reply_carrier(&plan),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationPlanResultDeferred)
    );
    let apply = BatchOp::ApplicationSchema(
        SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(SchemaMigrationApplyRequest {
            protocol_version: 1,
            target: target(),
            expected_predecessor: predecessor(),
            expected_fence_generation: 0,
            migration: SchemaMigrationSubmission {
                metadata: metadata(),
                function_dependencies: Vec::new(),
                operations: Vec::new(),
                checksum: [0; 32],
            },
        }),
    );
    assert_eq!(
        reply_carrier(&apply),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationApplyResultDeferred)
    );
}

/// The reserved seed-status id 3 is never a carrier.
#[test]
fn no_classification_yields_the_reserved_id() {
    let ops = [
        ddl::replication_status(),
        ddl::list_subscriptions(),
        ddl::list_publications(),
        ddl::changes_since(7).build(),
        BatchOp::Read(crate::query::read::ReadQuery::new("subscriptions")),
    ];
    for op in ops {
        if let AdminReplyCarrier::TypedRecord(id) = reply_carrier(&op) {
            assert_ne!(
                id,
                ReplyTypeId::SeedRepositoryStatusReserved,
                "the reserved id 3 must never be a reply carrier (op {op:?})"
            );
        }
    }
}
