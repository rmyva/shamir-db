use crate::wire::codec::WireCodec;

use super::{
    SchemaMigrationApplyRequest, SchemaMigrationPlanRequest, SchemaMigrationStatusRequest,
};

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(
    remote = "Self",
    tag = "operation",
    content = "payload",
    rename_all = "snake_case"
)]
#[wire_codec(crate = "crate")]
pub enum SchemaMigrationAdminOp {
    ApplicationSchemaStatus(SchemaMigrationStatusRequest),
    ApplicationSchemaPlan(SchemaMigrationPlanRequest),
    ApplyApplicationSchemaMigration(SchemaMigrationApplyRequest),
}
